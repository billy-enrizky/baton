import { describe, expect, it } from "bun:test";
import {
  COLD_START_TIMEOUT_MS,
  DEFAULT_TIMEOUT_MS,
  GIT_TIMEOUT_MS,
  NATIVE_HOST_UNAVAILABLE,
  PING_TIMEOUT_MS,
  SPEECH_TIMEOUT_MS,
  createNativeTransport,
  timeoutForCommand,
  timeoutResetDisposition,
  type NativePort,
} from "../src/background/transport";

function fakePort() {
  const messageListeners: ((message: { id?: number; [key: string]: unknown }) => void)[] = [];
  const disconnectListeners: (() => void)[] = [];
  const sent: { id?: number; command?: string }[] = [];
  let disconnects = 0;
  const port: NativePort = {
    onMessage: {
      addListener: (listener) => {
        messageListeners.push(listener);
      },
    },
    onDisconnect: {
      addListener: (listener) => {
        disconnectListeners.push(listener);
      },
    },
    postMessage: (message) => {
      sent.push(message as { id?: number; command?: string });
    },
    disconnect: () => {
      disconnects += 1;
    },
  };
  return {
    port,
    sent,
    disconnects: () => disconnects,
    receive(message: { id?: number; [key: string]: unknown }) {
      for (const listener of messageListeners) listener(message);
    },
    drop() {
      for (const listener of disconnectListeners) listener();
    },
  };
}

function manualTimers() {
  let now = 0;
  let next = 1;
  const timers = new Map<number, { at: number; run: () => void }>();
  return {
    schedule(run: () => void, ms: number) {
      const handle = next++;
      timers.set(handle, { at: now + ms, run });
      return handle;
    },
    cancel(handle: unknown) {
      timers.delete(handle as number);
    },
    advance(ms: number) {
      now += ms;
      const due = [...timers.entries()].sort((a, b) => a[1].at - b[1].at);
      for (const [handle, timer] of due) {
        if (!timers.has(handle) || timer.at > now) continue;
        timers.delete(handle);
        timer.run();
      }
    },
  };
}

type Outcome = { status: "pending" | "resolved" | "rejected"; value?: unknown };

function settle(promise: Promise<unknown>): Outcome {
  const outcome: Outcome = { status: "pending" };
  promise.then(
    (value) => {
      outcome.status = "resolved";
      outcome.value = value;
    },
    (error) => {
      outcome.status = "rejected";
      outcome.value = error;
    },
  );
  return outcome;
}

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

describe("native transport timing", () => {
  it("keeps the cold-start budget above the native host start-up worst case", () => {
    // native_host.rs may wait 15s for `baton serve`, spend 5s on its version
    // ping, 10s stopping an outdated host, 15s reconnecting, and 10s
    // bootstrapping its grant before reading Chrome's first line.
    expect(COLD_START_TIMEOUT_MS).toBeGreaterThan(55_000);
    expect(timeoutForCommand("status", false)).toBe(COLD_START_TIMEOUT_MS);
    expect(timeoutForCommand("ping", false)).toBe(COLD_START_TIMEOUT_MS);
    expect(timeoutForCommand("ping", true)).toBe(PING_TIMEOUT_MS);
    expect(timeoutForCommand("git-push", true)).toBe(GIT_TIMEOUT_MS);
    expect(timeoutForCommand("threads", true)).toBe(DEFAULT_TIMEOUT_MS);
  });

  it("waits past the slowest speech backend for a transcription reply", () => {
    // The host allows Whisper 120s and the OpenAI endpoint 60s; a warmed port
    // must not cut the request off at the 15s default.
    expect(SPEECH_TIMEOUT_MS).toBeGreaterThan(120_000);
    expect(timeoutForCommand("speech-transcribe", true)).toBe(SPEECH_TIMEOUT_MS);
    expect(timeoutForCommand("speech-transcribe", false)).toBe(SPEECH_TIMEOUT_MS);
    expect(timeoutForCommand("threads", true)).toBe(DEFAULT_TIMEOUT_MS);
  });

  it("waits on in-flight work instead of failing a ping", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const push = settle(transport.request({ command: "git-push" }));
    const ping = settle(transport.request({ command: "ping" }));

    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(ping.status).toBe("pending");
    expect(push.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);
    // Waiting for in-flight work does not resend the probe or duplicate it.
    expect(fake.sent).toHaveLength(2);

    fake.receive({ id: fake.sent[1]?.id, ok: true });
    await flush();
    expect(ping.status).toBe("resolved");

    fake.receive({ id: fake.sent[0]?.id, ok: true });
    await flush();
    expect(push.status).toBe("resolved");
  });

  it("does not let two concurrent pings wait forever", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const first = settle(transport.request({ command: "ping" }));
    const second = settle(transport.request({ command: "ping" }));

    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(first.status).toBe("pending");
    expect(second.status).toBe("pending");

    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(first.status).toBe("rejected");
    expect(second.status).toBe("rejected");
    expect(String(first.value)).not.toContain("ping timed out");
  });

  it("retries an idle ping once before reporting plain unavailability", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    let connects = 0;
    const transport = createNativeTransport({
      connect: () => {
        connects += 1;
        return fake.port;
      },
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});

    const ping = settle(transport.request({ command: "ping" }));
    expect(fake.sent).toHaveLength(1);
    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(ping.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);
    // The retry sends a second ping instead of only extending the timer.
    expect(fake.sent).toHaveLength(2);
    expect(fake.sent[1]?.command).toBe("ping");
    expect(fake.sent[1]?.id).toBe(fake.sent[0]?.id);

    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(ping.status).toBe("rejected");
    expect(String(ping.value)).toBe(`Error: ${NATIVE_HOST_UNAVAILABLE}`);
    expect(String(ping.value)).not.toContain("ping timed out");
    expect(fake.disconnects()).toBe(1);

    // The next request respawns the native host.
    const next = settle(transport.request({ command: "ping" }));
    expect(connects).toBe(2);
    fake.receive({ id: fake.sent.at(-1)?.id, ok: true });
    await flush();
    expect(next.status).toBe("resolved");
  });

  it("resolves an idle ping from the retried probe answer", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});

    const ping = settle(transport.request({ command: "ping" }));
    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(ping.status).toBe("pending");
    expect(fake.sent).toHaveLength(2);

    fake.receive({ id: fake.sent[1]?.id, ok: true });
    await flush();
    expect(ping.status).toBe("resolved");
    expect(fake.disconnects()).toBe(0);
  });

  it("does not let later polling extend a ping wait forever", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});

    const ping = settle(transport.request({ command: "ping" }));
    const poll = settle(transport.request({ command: "orchestration-runs" }));
    timers.advance(PING_TIMEOUT_MS);
    await flush();
    // The poll started after the ping, so it is not part of the wait set.
    expect(ping.status).toBe("pending");
    expect(poll.status).toBe("pending");

    const newerPoll = settle(transport.request({ command: "orchestration-runs" }));
    timers.advance(PING_TIMEOUT_MS);
    await flush();
    expect(ping.status).toBe("rejected");
    expect(String(ping.value)).toBe(`Error: ${NATIVE_HOST_UNAVAILABLE}`);
    expect(poll.status).toBe("rejected");
    expect(newerPoll.status).toBe("rejected");
    expect(fake.disconnects()).toBe(1);
  });

  it("gives a cold ping the whole start-up budget", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    const ping = settle(transport.request({ command: "ping" }));
    timers.advance(25_000);
    await flush();
    expect(ping.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);

    timers.advance(COLD_START_TIMEOUT_MS - 25_000);
    await flush();
    expect(ping.status).toBe("rejected");
    expect(String(ping.value)).toBe(`Error: ${NATIVE_HOST_UNAVAILABLE}`);
    expect(fake.disconnects()).toBe(1);
  });

  it("assigns resets only to a readiness probe or an idle cold port", () => {
    expect(timeoutResetDisposition("profiles", false, 1)).toBe("defer-reset");
    expect(timeoutResetDisposition("profiles", false, 0)).toBe("reset");
    expect(timeoutResetDisposition("profiles", true, 0)).toBe("keep");
    expect(timeoutResetDisposition("status", true, 1)).toBe("defer-reset");
    expect(timeoutResetDisposition("status", true, 0)).toBe("reset");
  });

  it("keeps a cold sibling waiter alive when another request times out", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    let connects = 0;
    const transport = createNativeTransport({
      connect: () => {
        connects += 1;
        return fake.port;
      },
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    const profiles = settle(transport.request({ command: "profiles" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));

    timers.advance(COLD_START_TIMEOUT_MS - 1_000);
    await flush();
    expect(profiles.status).toBe("rejected");
    expect(String(profiles.value)).toBe(
      "Error: native host timed out (profiles)",
    );
    expect(pick.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);

    // The sibling reply still lands on the same port and cancels the deferred
    // reset, so a healthy answer never tears the port down.
    fake.receive({ id: fake.sent[1]?.id, ok: true });
    await flush();
    expect(pick.status).toBe("resolved");
    expect(fake.disconnects()).toBe(0);
    expect(connects).toBe(1);
  });

  it("resets a cold port after the last timed-out sibling drains", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    let connects = 0;
    const transport = createNativeTransport({
      connect: () => {
        connects += 1;
        return fake.port;
      },
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    const profiles = settle(transport.request({ command: "profiles" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));

    timers.advance(COLD_START_TIMEOUT_MS - 1_000);
    await flush();
    expect(profiles.status).toBe("rejected");
    expect(pick.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);

    timers.advance(1_000);
    await flush();
    expect(pick.status).toBe("rejected");
    expect(String(pick.value)).toBe(
      "Error: native host timed out (project-pick-folder)",
    );
    expect(fake.disconnects()).toBe(1);

    const next = settle(transport.request({ command: "status" }));
    expect(connects).toBe(2);
    fake.receive({ id: fake.sent.at(-1)?.id, ok: true });
    await flush();
    expect(next.status).toBe("resolved");
  });

  it("queues later requests behind a deferred reset so polling cannot postpone it", async () => {
    const connections: ReturnType<typeof fakePort>[] = [];
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => {
        const next = fakePort();
        connections.push(next);
        return next.port;
      },
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    const first = connections[0]!;
    first.receive({});

    const status = settle(transport.request({ command: "status" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));
    timers.advance(DEFAULT_TIMEOUT_MS - 1_000);
    await flush();
    expect(status.status).toBe("rejected");
    expect(pick.status).toBe("pending");
    expect(first.disconnects()).toBe(0);
    expect(first.sent.map((entry) => entry.command)).toEqual([
      "status",
      "project-pick-folder",
    ]);

    // Polling arrives while the reset is deferred. It must wait outside the
    // draining port instead of joining pending and pushing the reset back.
    const pollOne = settle(transport.request({ command: "profiles" }));
    timers.advance(500);
    const pollTwo = settle(transport.request({ command: "profiles" }));
    expect(first.sent).toHaveLength(2);
    expect(pollOne.status).toBe("pending");
    expect(pollTwo.status).toBe("pending");

    timers.advance(500);
    await flush();
    expect(pick.status).toBe("rejected");
    expect(String(pick.value)).toBe(
      "Error: native host timed out (project-pick-folder)",
    );
    expect(first.disconnects()).toBe(1);
    expect(connections).toHaveLength(2);
    const second = connections[1]!;
    expect(second.sent.map((entry) => entry.command)).toEqual([
      "profiles",
      "profiles",
    ]);
    expect(pollOne.status).toBe("pending");
    expect(pollTwo.status).toBe("pending");

    // The queued requests start a fresh cold-port timer after the reset.
    timers.advance(DEFAULT_TIMEOUT_MS - 500);
    await flush();
    expect(pollOne.status).toBe("pending");
    expect(pollTwo.status).toBe("pending");

    second.receive({ id: second.sent[0]?.id, ok: true });
    second.receive({ id: second.sent[1]?.id, ok: true });
    await flush();
    expect(pollOne.status).toBe("resolved");
    expect(pollTwo.status).toBe("resolved");
  });

  it("flushes queued requests onto the warm port when a reply cancels the reset", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const status = settle(transport.request({ command: "status" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));
    timers.advance(DEFAULT_TIMEOUT_MS - 1_000);
    await flush();
    expect(status.status).toBe("rejected");
    expect(pick.status).toBe("pending");

    const poll = settle(transport.request({ command: "profiles" }));
    expect(fake.sent.map((entry) => entry.command)).toEqual([
      "status",
      "project-pick-folder",
    ]);

    fake.receive({ id: fake.sent[1]?.id, ok: true });
    await flush();
    expect(pick.status).toBe("resolved");
    expect(fake.disconnects()).toBe(0);
    expect(fake.sent.map((entry) => entry.command)).toEqual([
      "status",
      "project-pick-folder",
      "profiles",
    ]);

    fake.receive({ id: fake.sent[2]?.id, ok: true });
    await flush();
    expect(poll.status).toBe("resolved");
    expect(fake.disconnects()).toBe(0);
  });

  it("cancels a deferred status reset when a sibling answers", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const status = settle(transport.request({ command: "status" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));

    timers.advance(DEFAULT_TIMEOUT_MS - 1_000);
    await flush();
    expect(status.status).toBe("rejected");
    expect(String(status.value)).toBe("Error: native host timed out (status)");
    expect(pick.status).toBe("pending");
    expect(fake.disconnects()).toBe(0);

    fake.receive({ id: fake.sent[1]?.id, ok: true });
    await flush();
    expect(pick.status).toBe("resolved");
    expect(fake.disconnects()).toBe(0);
  });

  it("resets after a deferred status timeout once the sibling times out", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const status = settle(transport.request({ command: "status" }));
    timers.advance(1_000);
    const pick = settle(transport.request({ command: "project-pick-folder" }));

    timers.advance(DEFAULT_TIMEOUT_MS - 1_000);
    await flush();
    expect(status.status).toBe("rejected");
    expect(pick.status).toBe("pending");

    timers.advance(1_000);
    await flush();
    expect(pick.status).toBe("rejected");
    expect(String(pick.value)).toBe(
      "Error: native host timed out (project-pick-folder)",
    );
    expect(fake.disconnects()).toBe(1);
  });

  it("keeps the port on a warmed command timeout and resets it for status", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    const transport = createNativeTransport({
      connect: () => fake.port,
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});

    const threads = settle(transport.request({ command: "threads" }));
    timers.advance(DEFAULT_TIMEOUT_MS);
    await flush();
    expect(threads.status).toBe("rejected");
    expect(String(threads.value)).toBe("Error: native host timed out (threads)");
    expect(fake.disconnects()).toBe(0);

    const status = settle(transport.request({ command: "status" }));
    timers.advance(DEFAULT_TIMEOUT_MS);
    await flush();
    expect(status.status).toBe("rejected");
    expect(fake.disconnects()).toBe(1);
  });

  it("rejects pending work on disconnect and reconnects on the next request", async () => {
    const fake = fakePort();
    const timers = manualTimers();
    let connects = 0;
    const transport = createNativeTransport({
      connect: () => {
        connects += 1;
        return fake.port;
      },
      schedule: timers.schedule,
      cancel: timers.cancel,
    });
    transport.connectNative();
    fake.receive({});
    const threads = settle(transport.request({ command: "threads" }));

    fake.drop();
    await flush();
    expect(threads.status).toBe("rejected");
    expect(String(threads.value)).toBe("Error: native host disconnected");

    const next = settle(transport.request({ command: "ping" }));
    expect(connects).toBe(2);
    fake.receive({ id: fake.sent.at(-1)?.id, ok: true });
    await flush();
    expect(next.status).toBe("resolved");
  });
});
