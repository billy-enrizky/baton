export type NativePortMessage = { id?: number; [key: string]: unknown };

export type NativePort = {
  onMessage: { addListener: (listener: (message: NativePortMessage) => void) => void };
  onDisconnect: { addListener: (listener: () => void) => void };
  postMessage: (message: unknown) => void;
  disconnect: () => void;
};

export type NativeTransportOptions = {
  connect: () => NativePort;
  disconnectDetail?: () => string;
  schedule?: (callback: () => void, ms: number) => unknown;
  cancel?: (handle: unknown) => void;
};

export const COLD_START_TIMEOUT_MS = 60_000;
export const PING_TIMEOUT_MS = 5_000;
export const DEFAULT_TIMEOUT_MS = 15_000;
export const LONG_TIMEOUT_MS = 120_000;
export const TASKS_TIMEOUT_MS = 180_000;
export const GIT_TIMEOUT_MS = 180_000;
/// The host allows a local Whisper run 120 seconds and an endpoint request 60
/// seconds; the transport waits past the slowest backend plus reply overhead.
export const SPEECH_TIMEOUT_MS = 180_000;
export const PING_RETRY_ATTEMPTS = 1;

/// The native host can wait up to 15s for `baton serve`, spend 5s on its
/// build-version ping, 10s stopping an outdated host, 15s reconnecting, and
/// 10s bootstrapping its grant before it reads Chrome's first message. Never
/// name a timeout as a ping failure: the host reports only plain transport
/// state.
export const NATIVE_HOST_UNAVAILABLE = "native host unavailable";

const LONG_COMMANDS = new Set([
  "local-import",
  "openbrowser-install",
  "openbrowser-ensure",
  "harness-install",
  "update-check",
  "update-apply",
]);
// Repository hooks (lint-staged, secret scanners) can hold a commit or push
// well past the ordinary request budget.
const GIT_MUTATION_COMMANDS = new Set([
  "git-commit",
  "git-push",
  "git-pr-create",
  "git-pr-review",
  "git-pr-merge",
]);

export function timeoutForCommand(command: string, portWarmed: boolean): number {
  if (command === "tasks-list" || command === "task-start") {
    return TASKS_TIMEOUT_MS;
  }
  if (command === "speech-transcribe") {
    return SPEECH_TIMEOUT_MS;
  }
  if (LONG_COMMANDS.has(command)) {
    return LONG_TIMEOUT_MS;
  }
  if (GIT_MUTATION_COMMANDS.has(command)) {
    return GIT_TIMEOUT_MS;
  }
  // Cold-starting `baton serve`, replacing an outdated host, and bootstrapping
  // credentials can take up to 55s in native_host.rs; give an unwarmed port
  // headroom above that, and keep ping crisp once the port has answered.
  if (!portWarmed) {
    return COLD_START_TIMEOUT_MS;
  }
  if (command === "ping") {
    return PING_TIMEOUT_MS;
  }
  return DEFAULT_TIMEOUT_MS;
}

export type TimeoutResetDisposition = "keep" | "reset" | "defer-reset";

/// One timed-out command fails alone. A readiness probe or a cold port that
/// never answered asks for a reset; when other waiters are still pending the
/// reset waits until they settle so they never receive this command's timeout
/// detail. A warmed ordinary command keeps the port.
export function timeoutResetDisposition(
  command: string,
  portWarmed: boolean,
  otherPending: number,
): TimeoutResetDisposition {
  if (command !== "status" && portWarmed) return "keep";
  return otherPending > 0 ? "defer-reset" : "reset";
}

type Waiter = {
  command: string;
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: unknown;
  pingAttempts: number;
  message: Record<string, unknown>;
  pingWaitsFor: Set<number> | null;
};

export function createNativeTransport(options: NativeTransportOptions) {
  const schedule =
    options.schedule ?? ((callback: () => void, ms: number) => setTimeout(callback, ms));
  const cancel =
    options.cancel ??
    ((handle: unknown) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  const disconnectDetail = options.disconnectDetail ?? (() => "native host disconnected");

  const pending = new Map<number, Waiter>();
  const queuedWaiters = new Map<number, Waiter>();
  let nativePort: NativePort | null = null;
  let portWarmed = false;
  let lastError: string | null = null;
  let resetWhenIdle = false;
  let resetReason: string | null = null;
  let flushingQueued = false;
  let nextId = 1;

  function clearDeferredReset() {
    resetWhenIdle = false;
    resetReason = null;
  }

  function rejectQueued(detail: string) {
    const waiting = [...queuedWaiters.values()];
    queuedWaiters.clear();
    for (const waiter of waiting) waiter.reject(new Error(detail));
  }

  /// Requests that arrive while a reset is deferred wait outside the draining
  /// port. Once the port is replaced (or a reply cancels the deferred reset),
  /// they are posted together on the live port so later polling cannot keep
  /// pushing the reset back.
  function flushQueued() {
    if (queuedWaiters.size === 0 || flushingQueued) return;
    flushingQueued = true;
    try {
      connectNative();
      if (!nativePort) {
        rejectQueued(lastError ?? NATIVE_HOST_UNAVAILABLE);
        return;
      }
      while (queuedWaiters.size > 0) {
        const next = queuedWaiters.entries().next();
        if (next.done) break;
        const [id, waiter] = next.value;
        queuedWaiters.delete(id);
        if (waiter.command === "ping") waiter.pingWaitsFor = pendingWorkIds();
        waiter.timer = schedule(() => onTimeout(id), timeoutForCommand(waiter.command, portWarmed));
        pending.set(id, waiter);
        try {
          nativePort.postMessage(waiter.message);
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error);
          cancel(waiter.timer);
          pending.delete(id);
          waiter.reject(new Error(detail));
          rejectQueued(detail);
          resetNativePort(detail);
          return;
        }
      }
    } finally {
      flushingQueued = false;
    }
  }

  function resetNativePort(reason: string) {
    clearDeferredReset();
    const port = nativePort;
    nativePort = null;
    portWarmed = false;
    lastError = reason;
    if (port) {
      try {
        port.disconnect();
      } catch {
        // Already disconnected.
      }
    }
    for (const waiter of pending.values()) {
      cancel(waiter.timer);
      waiter.reject(new Error(reason));
    }
    pending.clear();
    if (queuedWaiters.size > 0) flushQueued();
  }

  function connectNative() {
    if (nativePort) return;
    try {
      const port = options.connect();
      nativePort = port;
      portWarmed = false;
      lastError = null;
      clearDeferredReset();
      port.onMessage.addListener((message) => {
        portWarmed = true;
        const deferredReset = resetWhenIdle;
        clearDeferredReset();
        if (typeof message?.id === "number") {
          const waiter = pending.get(message.id);
          if (waiter) {
            pending.delete(message.id);
            cancel(waiter.timer);
            waiter.resolve(message);
          }
        }
        // A live answer cancels the deferred reset and lets queued requests
        // use the now-warm port.
        if (deferredReset) flushQueued();
      });
      port.onDisconnect.addListener(() => {
        if (nativePort !== port) return;
        resetNativePort(disconnectDetail());
      });
    } catch (error) {
      lastError = String(error);
    }
  }

  /// One native port carries every request. While a request that was already
  /// pending when the ping was sent is still inside its own timeout, the host
  /// is alive and working, so the readiness probe waits for it instead of
  /// failing or tearing down in-flight work. Later requests do not extend the
  /// wait: an idle ping still settles and unblocks Reconnect on a wedged port.
  function pendingWorkIds() {
    const ids = new Set<number>();
    for (const [otherId, other] of pending) {
      if (other.command !== "ping") ids.add(otherId);
    }
    return ids;
  }

  function waitedWorkIsPending(waiter: Waiter) {
    if (!waiter.pingWaitsFor) return false;
    for (const id of waiter.pingWaitsFor) {
      if (pending.has(id)) return true;
    }
    return false;
  }

  function fail(id: number, waiter: Waiter, detail: string, reset: boolean) {
    pending.delete(id);
    if (reset) {
      resetNativePort(detail);
    } else if (resetWhenIdle && pending.size === 0 && nativePort) {
      // The last waiter settled after a deferred reset, so no in-flight
      // sibling can be rejected by the disconnect.
      resetNativePort(resetReason ?? NATIVE_HOST_UNAVAILABLE);
    }
    waiter.reject(new Error(detail));
  }

  function onTimeout(id: number) {
    const waiter = pending.get(id);
    if (!waiter) return;
    if (waiter.command === "ping") {
      onPingTimeout(id, waiter);
      return;
    }
    const detail = waiter.command
      ? `native host timed out (${waiter.command})`
      : "native host timed out";
    const disposition = timeoutResetDisposition(
      waiter.command,
      portWarmed,
      pending.size - 1,
    );
    if (disposition === "defer-reset") {
      resetWhenIdle = true;
      resetReason = detail;
    }
    fail(id, waiter, detail, disposition === "reset");
  }

  function resendPing(id: number, waiter: Waiter) {
    waiter.timer = schedule(() => onTimeout(id), PING_TIMEOUT_MS);
    try {
      if (!nativePort) throw new Error(NATIVE_HOST_UNAVAILABLE);
      nativePort.postMessage(waiter.message);
    } catch (error) {
      cancel(waiter.timer);
      fail(id, waiter, error instanceof Error ? error.message : String(error), true);
    }
  }

  function onPingTimeout(id: number, waiter: Waiter) {
    if (waitedWorkIsPending(waiter)) {
      waiter.timer = schedule(() => onTimeout(id), PING_TIMEOUT_MS);
      return;
    }
    // An idle port that has answered before should answer a ping at once;
    // probe it again before deciding the host is wedged.
    if (portWarmed && waiter.pingAttempts < PING_RETRY_ATTEMPTS) {
      waiter.pingAttempts += 1;
      resendPing(id, waiter);
      return;
    }
    fail(id, waiter, NATIVE_HOST_UNAVAILABLE, true);
  }

  function request(payload: Record<string, unknown>) {
    const command = typeof payload.command === "string" ? payload.command : "";
    // Pages number their own requests, so two workspaces can reuse an id.
    // The worker owns correlation and must assign a unique id per port.
    if (resetWhenIdle && nativePort) {
      const id = nextId++;
      const message = { ...payload, id };
      return new Promise((resolve, reject) => {
        queuedWaiters.set(id, {
          command,
          resolve,
          reject,
          timer: null,
          pingAttempts: 0,
          message,
          pingWaitsFor: null,
        });
      });
    }
    connectNative();
    if (!nativePort) {
      return Promise.reject(new Error(lastError ?? NATIVE_HOST_UNAVAILABLE));
    }
    const id = nextId++;
    const message = { ...payload, id };
    return new Promise((resolve, reject) => {
      const waiter: Waiter = {
        command,
        resolve,
        reject,
        timer: null,
        pingAttempts: 0,
        message,
        pingWaitsFor: command === "ping" ? pendingWorkIds() : null,
      };
      waiter.timer = schedule(() => onTimeout(id), timeoutForCommand(command, portWarmed));
      pending.set(id, waiter);
      try {
        nativePort?.postMessage(message);
      } catch (error) {
        cancel(waiter.timer);
        resetNativePort(error instanceof Error ? error.message : String(error));
      }
    });
  }

  return { connectNative, request };
}
