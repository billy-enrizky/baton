/// The turn poll lifecycle is one explicit phase. Every poll tick, retry, and
/// terminal decision reads this value, so a transport timeout can pause a
/// running turn without ending it, stopping the loop, or clearing the spinner.
export type TurnPollPhase =
  | "idle"
  | "opening"
  | "starting"
  | "running"
  | "settling"
  | "retrying"
  | "ended"
  | "stalled";

export type ActiveTurnPollPhase = "opening" | "starting" | "running" | "settling";

export type TurnPollSessionPhase = ActiveTurnPollPhase | "retrying";

export type TurnPollState = {
  phase: TurnPollPhase;
  /// True while the loop should keep scheduling poll ticks.
  polling: boolean;
  /// True while the turn spinner should stay visible.
  turnRunning: boolean;
  /// The phase a transport timeout resumes once the host answers again.
  resumePhase: ActiveTurnPollPhase | null;
  /// Consecutive transport failures, capped by `TURN_RETRY_MAX_FAILURES`.
  transportFailures: number;
  /// Time spent in successful polls with no activity since the turn began.
  /// Retry gaps never count, so a slow bridge cannot fake "did not start".
  emptyElapsedMs: number;
  /// Timestamp of the previous successful poll; null freezes the empty clock.
  lastSuccessAt: number | null;
  /// True once any poll saw activity for the current turn or drained queue.
  sawActivity: boolean;
  /// Monotonic session id; a reply from an older session is ignored.
  epoch: number;
};

export type TurnPollEvent =
  | { type: "begin"; now: number; expectingTurn: boolean; turnRunning?: boolean }
  | { type: "stop" }
  | { type: "wake"; now: number }
  | {
      type: "poll";
      now: number;
      hasMessages: boolean;
      hostRunning: boolean;
      rejection: boolean;
      pendingSubmit: boolean;
      drainGrace: boolean;
    }
  | { type: "transport-error"; now: number }
  | { type: "host-error"; now: number }
  | {
      type: "settled";
      now: number;
      outcome: "drained" | "busy" | "idle" | "error" | null;
    };

export type TurnPollEffect =
  | { type: "none" }
  | { type: "poll"; delayMs: number }
  | { type: "check-queue" }
  | { type: "refresh" }
  | { type: "rejected" }
  | { type: "stalled" }
  | { type: "host-error" };

export type TurnPollTransition = {
  state: TurnPollState;
  effect: TurnPollEffect;
};

export const TURN_POLL_INTERVAL_MS = 250;
/// A turn accepted by `submit` may take a moment to appear as running in the
/// host; keep the spinner through that grace window instead of settling.
export const TURN_SPAWN_GRACE_MS = 3000;
/// A submitted turn that never shows any activity is reported as not started
/// only after this much successful empty polling.
export const TURN_DID_NOT_START_MS = 15000;
export const TURN_RETRY_MAX_MS = 2000;
export const TURN_RETRY_MAX_FAILURES = 8;

export const INITIAL_TURN_POLL: TurnPollState = {
  phase: "idle",
  polling: false,
  turnRunning: false,
  resumePhase: null,
  transportFailures: 0,
  emptyElapsedMs: 0,
  lastSuccessAt: null,
  sawActivity: false,
  epoch: 0,
};

function nextEpoch(state: TurnPollState): number {
  return state.epoch + 1;
}

function settledState(state: TurnPollState, phase: "ended" | "stalled"): TurnPollState {
  return {
    ...state,
    phase,
    polling: false,
    turnRunning: false,
    resumePhase: null,
    transportFailures: 0,
    emptyElapsedMs: 0,
    lastSuccessAt: null,
    sawActivity: false,
  };
}

/// Starts a poll session for a submitted/retried/drained turn (`starting`) or
/// an opened/restored thread whose host state is not known yet (`opening`).
/// Only a fresh loop (or a thread switch) advances the epoch: a begin inside
/// the same active loop keeps its in-flight tick valid.
export function beginTurnPoll(
  state: TurnPollState,
  options: {
    now: number;
    expectingTurn: boolean;
    turnRunning?: boolean;
    newSession?: boolean;
  },
): TurnPollState {
  const turnRunning = options.expectingTurn ? true : (options.turnRunning ?? false);
  return {
    phase: options.expectingTurn ? "starting" : "opening",
    polling: true,
    turnRunning,
    resumePhase: null,
    transportFailures: 0,
    emptyElapsedMs: 0,
    lastSuccessAt: options.now,
    sawActivity: false,
    epoch:
      state.polling && !options.newSession ? state.epoch : nextEpoch(state),
  };
}

/// Ends the poll loop and clears every busy claim. Advancing the epoch makes
/// an in-flight reply land in a dead session.
export function stopTurnPoll(state: TurnPollState): TurnPollState {
  if (!state.polling && !state.turnRunning && state.phase === "idle") return state;
  return {
    ...INITIAL_TURN_POLL,
    epoch: nextEpoch(state),
  };
}

/// Keeps an active loop alive for a caller that only needs polling (interrupt,
/// a busy queue drain). A stopped loop restarts as `opening` without claiming a
/// turn it was not told about.
export function ensureTurnPoll(state: TurnPollState, now: number): TurnPollState {
  if (state.polling) return state;
  return beginTurnPoll(state, {
    now,
    expectingTurn: false,
    turnRunning: state.turnRunning,
  });
}

function retryDelayMs(failures: number): number {
  const shift = Math.max(0, failures - 1);
  return Math.min(TURN_POLL_INTERVAL_MS * 2 ** shift, TURN_RETRY_MAX_MS);
}

export function reduceTurnPoll(
  state: TurnPollState,
  event: TurnPollEvent,
): TurnPollTransition {
  switch (event.type) {
    case "begin":
      return {
        state: beginTurnPoll(state, event),
        effect: { type: "none" },
      };
    case "stop":
      return { state: stopTurnPoll(state), effect: { type: "none" } };
    case "wake":
      // A loop that resumes after a pause must not count the paused time
      // against the "did not start" clock.
      if (!state.polling || state.lastSuccessAt === event.now) {
        return { state, effect: { type: "none" } };
      }
      return {
        state: { ...state, lastSuccessAt: event.now },
        effect: { type: "none" },
      };
    case "transport-error": {
      if (!isActive(state.phase)) {
        return { state, effect: { type: "none" } };
      }
      const transportFailures = Math.min(
        state.transportFailures + 1,
        TURN_RETRY_MAX_FAILURES,
      );
      const resumePhase =
        state.phase === "retrying"
          ? (state.resumePhase ?? "opening")
          : state.phase;
      return {
        state: {
          ...state,
          phase: "retrying",
          polling: true,
          resumePhase,
          transportFailures,
          // Freeze the empty clock: retry time is not successful polling.
          lastSuccessAt: null,
        },
        effect: { type: "poll", delayMs: retryDelayMs(transportFailures) },
      };
    }
    case "host-error": {
      if (!isActive(state.phase)) {
        return { state, effect: { type: "none" } };
      }
      return {
        state: settledState(state, "ended"),
        effect: { type: "host-error" },
      };
    }
    case "settled":
      return settleTurnPoll(state, event);
    case "poll":
      return pollTurnPoll(state, event);
  }
}

function isActive(phase: TurnPollPhase): phase is TurnPollSessionPhase {
  return (
    phase === "opening" ||
    phase === "starting" ||
    phase === "running" ||
    phase === "settling" ||
    phase === "retrying"
  );
}

function pollTurnPoll(
  state: TurnPollState,
  event: Extract<TurnPollEvent, { type: "poll" }>,
): TurnPollTransition {
  if (!isActive(state.phase)) {
    return { state, effect: { type: "none" } };
  }
  const phase: ActiveTurnPollPhase =
    state.phase === "retrying" ? (state.resumePhase ?? "opening") : state.phase;
  const cleared: TurnPollState = {
    ...state,
    transportFailures: 0,
    resumePhase: null,
    lastSuccessAt: event.now,
  };
  const activity = event.hasMessages || event.hostRunning;

  if (event.rejection && !activity && event.pendingSubmit) {
    return {
      state: settledState(cleared, "ended"),
      effect: { type: "rejected" },
    };
  }

  const elapsedDelta =
    state.lastSuccessAt === null
      ? 0
      : Math.max(0, event.now - state.lastSuccessAt);
  const sawActivity = cleared.sawActivity || activity;
  const emptyElapsedMs = activity
    ? 0
    : Math.min(state.emptyElapsedMs + elapsedDelta, TURN_DID_NOT_START_MS);

  if (event.hostRunning) {
    return {
      state: {
        ...cleared,
        phase: "running",
        polling: true,
        turnRunning: true,
        emptyElapsedMs: 0,
        sawActivity: true,
      },
      effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
    };
  }

  const awaitingStart =
    !activity && event.pendingSubmit && emptyElapsedMs < TURN_SPAWN_GRACE_MS;
  if (phase === "starting" && awaitingStart) {
    return {
      state: {
        ...cleared,
        phase: "starting",
        polling: true,
        turnRunning: true,
        emptyElapsedMs,
        sawActivity,
      },
      effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
    };
  }

  // The drain grace belongs to the turn that just drained, never to a thread
  // that was merely opened while the grace was running down.
  const drainGrace = event.drainGrace && phase !== "opening";
  if (sawActivity || drainGrace) {
    return {
      state: {
        ...cleared,
        phase: "settling",
        polling: true,
        turnRunning: cleared.turnRunning,
        emptyElapsedMs,
        sawActivity,
      },
      effect: { type: "check-queue" },
    };
  }

  if (phase === "starting") {
    if (emptyElapsedMs >= TURN_DID_NOT_START_MS) {
      return {
        state: settledState(cleared, "stalled"),
        effect: { type: "stalled" },
      };
    }
    return {
      state: {
        ...cleared,
        phase: "starting",
        polling: true,
        turnRunning: true,
        emptyElapsedMs,
        sawActivity: false,
      },
      effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
    };
  }

  if (phase === "opening") {
    // The host answered and the thread is idle. An opened idle thread must
    // never sit in a poll loop until the 15 second stall.
    return {
      state: settledState(cleared, "ended"),
      effect: { type: "none" },
    };
  }

  // A turn that was running (or settling) and stopped without new messages
  // still checks its queue before ending.
  return {
    state: {
      ...cleared,
      phase: "settling",
      polling: true,
      turnRunning: cleared.turnRunning,
      emptyElapsedMs,
      sawActivity,
    },
    effect: { type: "check-queue" },
  };
}

function settleTurnPoll(
  state: TurnPollState,
  event: Extract<TurnPollEvent, { type: "settled" }>,
): TurnPollTransition {
  if (state.phase !== "settling" && state.phase !== "retrying") {
    return { state, effect: { type: "none" } };
  }
  switch (event.outcome) {
    case "drained":
      return {
        state: {
          ...state,
          phase: "starting",
          polling: true,
          turnRunning: true,
          resumePhase: null,
          transportFailures: 0,
          emptyElapsedMs: 0,
          lastSuccessAt: event.now,
          sawActivity: false,
        },
        effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
      };
    case "busy":
    case null:
      return {
        state: {
          ...state,
          phase: "settling",
          polling: true,
          resumePhase: null,
          transportFailures: 0,
        },
        effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
      };
    case "idle":
      if (!state.sawActivity) {
        // The queue is empty but the drained turn has not shown up yet.
        // Keep polling within the grace window instead of settling early.
        return {
          state: {
            ...state,
            phase: "starting",
            polling: true,
            resumePhase: null,
            transportFailures: 0,
          },
          effect: { type: "poll", delayMs: TURN_POLL_INTERVAL_MS },
        };
      }
      return {
        state: settledState(state, "ended"),
        effect: { type: "refresh" },
      };
    case "error":
      return {
        state: settledState(state, "ended"),
        effect: { type: "refresh" },
      };
  }
}
