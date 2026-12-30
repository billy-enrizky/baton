import { describe, expect, it } from "bun:test";
import {
  INITIAL_TURN_POLL,
  TURN_DID_NOT_START_MS,
  TURN_POLL_INTERVAL_MS,
  TURN_RETRY_MAX_MS,
  TURN_SPAWN_GRACE_MS,
  beginTurnPoll,
  ensureTurnPoll,
  reduceTurnPoll,
  stopTurnPoll,
  type TurnPollEvent,
  type TurnPollState,
  type TurnPollTransition,
} from "../src/workspace/turnPollModel";

function apply(
  state: TurnPollState,
  event: TurnPollEvent,
): TurnPollTransition {
  return reduceTurnPoll(state, event);
}

function started(now = 0, expectingTurn = true): TurnPollState {
  return beginTurnPoll(INITIAL_TURN_POLL, { now, expectingTurn });
}

function poll(
  state: TurnPollState,
  now: number,
  overrides: Partial<Extract<TurnPollEvent, { type: "poll" }>> = {},
): TurnPollTransition {
  return apply(state, {
    type: "poll",
    now,
    hasMessages: false,
    hostRunning: false,
    rejection: false,
    pendingSubmit: false,
    drainGrace: false,
    ...overrides,
  });
}

describe("turn poll model", () => {
  it("starts a submitted turn in starting with the spinner and a fresh epoch", () => {
    const state = started(100);
    expect(state.phase).toBe("starting");
    expect(state.polling).toBe(true);
    expect(state.turnRunning).toBe(true);
    expect(state.epoch).toBe(1);
    expect(state.lastSuccessAt).toBe(100);
  });

  it("opens an idle thread without claiming a running turn", () => {
    const state = beginTurnPoll(INITIAL_TURN_POLL, {
      now: 100,
      expectingTurn: false,
    });
    expect(state.phase).toBe("opening");
    expect(state.polling).toBe(true);
    expect(state.turnRunning).toBe(false);
    expect(state.epoch).toBe(1);
  });

  it("keeps the epoch while a begin lands inside an active loop", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const again = beginTurnPoll(running, { now: 300, expectingTurn: true });
    expect(again.epoch).toBe(running.epoch);
    expect(again.phase).toBe("starting");
  });

  it("starts a fresh session when switching threads inside an active loop", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const switched = beginTurnPoll(running, {
      now: 300,
      expectingTurn: false,
      newSession: true,
    });
    expect(switched.epoch).toBe(running.epoch + 1);
    expect(switched.phase).toBe("opening");
    expect(switched.polling).toBe(true);
    expect(switched.turnRunning).toBe(false);
  });

  it("turns the spinner on when the host reports the turn running", () => {
    const opened = beginTurnPoll(INITIAL_TURN_POLL, { now: 0, expectingTurn: false });
    const next = poll(opened, 250, { hostRunning: true });
    expect(next.state.phase).toBe("running");
    expect(next.state.turnRunning).toBe(true);
    expect(next.state.sawActivity).toBe(true);
    expect(next.effect).toEqual({ type: "poll", delayMs: TURN_POLL_INTERVAL_MS });
  });

  it("holds the starting grace for a pending submit and keeps the spinner through it", () => {
    let state = started(0);
    for (let now = 250; now <= TURN_SPAWN_GRACE_MS; now += 250) {
      const next = poll(state, now, { pendingSubmit: true });
      expect(next.state.phase).toBe("starting");
      expect(next.state.turnRunning).toBe(true);
      expect(next.effect).toEqual({ type: "poll", delayMs: TURN_POLL_INTERVAL_MS });
      state = next.state;
    }
    const afterGrace = poll(state, TURN_SPAWN_GRACE_MS + 250, { pendingSubmit: true });
    expect(afterGrace.state.phase).toBe("starting");
    expect(afterGrace.state.turnRunning).toBe(true);
  });

  it("stalls only after 15s of successful empty polls and clears the spinner", () => {
    let state = started(0);
    let transition = poll(state, 250, { pendingSubmit: true });
    state = transition.state;
    let now = 250;
    while (now < TURN_DID_NOT_START_MS) {
      now += 250;
      transition = poll(state, now, { pendingSubmit: true });
      state = transition.state;
      if (transition.effect.type === "stalled") break;
    }
    expect(transition.effect).toEqual({ type: "stalled" });
    expect(state.phase).toBe("stalled");
    expect(state.polling).toBe(false);
    expect(state.turnRunning).toBe(false);
  });

  it("freezes the empty clock across transport failures so retries never fake a stall", () => {
    let state = started(0);
    state = poll(state, 250, { pendingSubmit: true }).state;
    expect(state.emptyElapsedMs).toBe(250);
    const timeout = apply(state, { type: "transport-error", now: 500 });
    expect(timeout.state.phase).toBe("retrying");
    expect(timeout.state.emptyElapsedMs).toBe(250);
    expect(timeout.state.lastSuccessAt).toBeNull();
    expect(timeout.effect.type).toBe("poll");
    // Even a long outage must not add to the empty clock.
    const late = poll(timeout.state, 60000, { pendingSubmit: true });
    expect(late.state.emptyElapsedMs).toBe(250);
    expect(late.state.phase).toBe("starting");
    expect(late.state.turnRunning).toBe(true);
  });

  it("keeps polling, the turn, and the spinner through a transport timeout while running", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const timeout = apply(running, { type: "transport-error", now: 500 });
    expect(timeout.state.phase).toBe("retrying");
    expect(timeout.state.resumePhase).toBe("running");
    expect(timeout.state.polling).toBe(true);
    expect(timeout.state.turnRunning).toBe(true);
    expect(timeout.state.transportFailures).toBe(1);
    expect(timeout.effect).toEqual({ type: "poll", delayMs: 250 });

    const second = apply(timeout.state, { type: "transport-error", now: 750 });
    expect(second.state.transportFailures).toBe(2);
    expect(second.effect).toEqual({ type: "poll", delayMs: 500 });

    const third = apply(second.state, { type: "transport-error", now: 1250 });
    expect(third.effect).toEqual({ type: "poll", delayMs: 1000 });

    let backoff = third;
    for (let index = 0; index < 10; index++) {
      backoff = apply(backoff.state, { type: "transport-error", now: 2000 + index });
    }
    expect(backoff.effect).toEqual({ type: "poll", delayMs: TURN_RETRY_MAX_MS });
    expect(backoff.state.turnRunning).toBe(true);
    expect(backoff.state.phase).toBe("retrying");

    const recovered = poll(backoff.state, 10000, { hostRunning: true });
    expect(recovered.state.phase).toBe("running");
    expect(recovered.state.transportFailures).toBe(0);
    expect(recovered.state.turnRunning).toBe(true);
  });

  it("never ends a running turn on a timeout or a stale reply", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const timedOut = apply(running, { type: "transport-error", now: 500 }).state;
    expect(timedOut.polling).toBe(true);
    expect(timedOut.turnRunning).toBe(true);
    // A page that answers after the timeout still sees the host running.
    const answered = poll(timedOut, 900, { hostRunning: true }).state;
    expect(answered.phase).toBe("running");
    expect(answered.turnRunning).toBe(true);
  });

  it("ends the loop and drops late replies after stop", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const stopped = stopTurnPoll(running);
    expect(stopped.phase).toBe("idle");
    expect(stopped.polling).toBe(false);
    expect(stopped.turnRunning).toBe(false);
    expect(stopped.epoch).toBe(running.epoch + 1);
    const stale = poll(stopped, 500, { hostRunning: true });
    expect(stale.state).toBe(stopped);
    expect(stale.effect).toEqual({ type: "none" });
  });

  it("resumes a queue check after a transport failure while settling", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const settling = poll(running, 500).state;
    expect(settling.phase).toBe("settling");
    expect(settling.turnRunning).toBe(true);
    const timeout = apply(settling, { type: "transport-error", now: 600 });
    expect(timeout.state.resumePhase).toBe("settling");
    const recovered = poll(timeout.state, 1500);
    expect(recovered.state.phase).toBe("settling");
    expect(recovered.effect).toEqual({ type: "check-queue" });
  });

  it("keeps an opening thread from inheriting the drain grace", () => {
    const opened = beginTurnPoll(INITIAL_TURN_POLL, { now: 0, expectingTurn: false });
    const next = poll(opened, 250, { drainGrace: true });
    expect(next.state.phase).toBe("ended");
    expect(next.state.polling).toBe(false);
    expect(next.effect).toEqual({ type: "none" });
  });

  it("settles an idle opened thread instead of waiting for the 15s stall", () => {
    const opened = beginTurnPoll(INITIAL_TURN_POLL, { now: 0, expectingTurn: false });
    const idle = poll(opened, 250);
    expect(idle.state.phase).toBe("ended");
    expect(idle.state.polling).toBe(false);
    expect(idle.state.turnRunning).toBe(false);
  });

  it("checks the queue after a turn stops with activity and refreshes on empty", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const settle = poll(running, 500, { hasMessages: true });
    expect(settle.effect).toEqual({ type: "check-queue" });
    expect(settle.state.phase).toBe("settling");
    expect(settle.state.turnRunning).toBe(true);
    const done = apply(settle.state, { type: "settled", now: 600, outcome: "idle" });
    expect(done.state.phase).toBe("ended");
    expect(done.state.polling).toBe(false);
    expect(done.state.turnRunning).toBe(false);
    expect(done.effect).toEqual({ type: "refresh" });
  });

  it("drains a queued turn and resets the empty clock for it", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const settle = poll(running, 500, { hasMessages: true }).state;
    const drained = apply(settle, { type: "settled", now: 700, outcome: "drained" });
    expect(drained.state.phase).toBe("starting");
    expect(drained.state.turnRunning).toBe(true);
    expect(drained.state.polling).toBe(true);
    expect(drained.state.emptyElapsedMs).toBe(0);
    expect(drained.effect).toEqual({ type: "poll", delayMs: TURN_POLL_INTERVAL_MS });
  });

  it("keeps polling when a queue drain is busy or reports an error outcome", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const settle = poll(running, 500, { hasMessages: true }).state;
    const busy = apply(settle, { type: "settled", now: 700, outcome: "busy" });
    expect(busy.state.phase).toBe("settling");
    expect(busy.effect).toEqual({ type: "poll", delayMs: TURN_POLL_INTERVAL_MS });
    const nulled = apply(settle, { type: "settled", now: 700, outcome: null });
    expect(nulled.state.phase).toBe("settling");
    const errored = apply(settle, { type: "settled", now: 700, outcome: "error" });
    expect(errored.state.phase).toBe("ended");
    expect(errored.effect).toEqual({ type: "refresh" });
  });

  it("keeps polling when a drain-grace queue read is empty with no activity yet", () => {
    const starting = started(0);
    const settle = poll(starting, 250, { drainGrace: true });
    expect(settle.effect).toEqual({ type: "check-queue" });
    expect(settle.state.turnRunning).toBe(true);
    const empty = apply(settle.state, { type: "settled", now: 300, outcome: "idle" });
    expect(empty.state.phase).toBe("starting");
    expect(empty.state.polling).toBe(true);
    expect(empty.state.turnRunning).toBe(true);
    expect(empty.effect).toEqual({ type: "poll", delayMs: TURN_POLL_INTERVAL_MS });
  });

  it("ends the loop and clears the spinner on a host rejection while pending", () => {
    const starting = started(0);
    const rejected = poll(starting, 250, { rejection: true, pendingSubmit: true });
    expect(rejected.state.phase).toBe("ended");
    expect(rejected.state.polling).toBe(false);
    expect(rejected.state.turnRunning).toBe(false);
    expect(rejected.effect).toEqual({ type: "rejected" });
  });

  it("ignores a rejection that arrives with activity for the turn", () => {
    const starting = started(0);
    const next = poll(starting, 250, {
      rejection: true,
      pendingSubmit: true,
      hasMessages: true,
    });
    expect(next.state.phase).toBe("settling");
    expect(next.effect).not.toEqual({ type: "rejected" });
  });

  it("ends the loop and clears the spinner on a real host error", () => {
    const running = poll(started(0), 250, { hostRunning: true }).state;
    const failed = apply(running, { type: "host-error", now: 500 });
    expect(failed.state.phase).toBe("ended");
    expect(failed.state.polling).toBe(false);
    expect(failed.state.turnRunning).toBe(false);
    expect(failed.effect).toEqual({ type: "host-error" });
  });

  it("restarts a stopped loop without claiming a turn it was not told about", () => {
    const stopped = stopTurnPoll(started(0));
    const ensured = ensureTurnPoll(stopped, 100);
    expect(ensured.phase).toBe("opening");
    expect(ensured.polling).toBe(true);
    expect(ensured.turnRunning).toBe(false);
    const active = poll(started(0), 250, { hostRunning: true }).state;
    expect(ensureTurnPoll(active, 300)).toBe(active);
  });
});
