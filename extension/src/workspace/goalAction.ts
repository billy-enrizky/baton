import type { GoalAction } from "./goalModel";

/// One explicit lifecycle for the composer goal chip and banner actions
/// (`thread-goal`: set, pause, resume, clear). Each thread owns at most one
/// in-flight action: a repeat click on a thread that is still working is
/// dropped, another thread can act while the first is still working, only the
/// newest request for a thread clears its spinner or shows its error, and a
/// success closes the goal menu only when the reply belongs to the thread that
/// is still on screen.

export type GoalActionRequest = {
  requestId: number;
  threadId: string;
  action: GoalAction;
};

export type GoalActionFailure = {
  threadId: string;
  action: GoalAction;
  /// The objective a failed `set` tried to write, so Try again can replay it.
  objective: string | null;
  message: string;
};

export type GoalActionState = {
  /// Monotonic id for the newest request across all threads.
  seq: number;
  /// In-flight request per thread id.
  pending: Record<string, GoalActionRequest>;
  /// Only the newest failure is kept, keyed to its thread.
  failure: GoalActionFailure | null;
};

export const INITIAL_GOAL_ACTION: GoalActionState = {
  seq: 0,
  pending: {},
  failure: null,
};

export type GoalActionBegin = {
  started: boolean;
  requestId: number | null;
  state: GoalActionState;
};

/// Starts pause, resume, clear, or set for one thread. A repeat click on the
/// thread that is already working is dropped; another thread starts its own
/// action without clearing the first thread's spinner.
export function beginGoalAction(
  state: GoalActionState,
  threadId: string,
  action: GoalAction,
): GoalActionBegin {
  if (state.pending[threadId]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [threadId]: { requestId, threadId, action },
      },
      failure: null,
    },
  };
}

/// True only while `requestId` is still the newest request for its thread.
export function isGoalActionCurrent(
  state: GoalActionState,
  threadId: string,
  requestId: number,
): boolean {
  return state.pending[threadId]?.requestId === requestId;
}

/// The newest reply for this thread landed, so its spinner clears.
export function goalActionDone(
  state: GoalActionState,
  threadId: string,
  requestId: number,
): GoalActionState {
  if (!isGoalActionCurrent(state, threadId, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[threadId];
  return { ...state, pending };
}

/// The newest failure for this thread landed, so its spinner clears and the
/// plain error shows on that thread only.
export function goalActionFailed(
  state: GoalActionState,
  threadId: string,
  requestId: number,
  action: GoalAction,
  objective: string | null,
  message: string,
): GoalActionState {
  if (!isGoalActionCurrent(state, threadId, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[threadId];
  return {
    seq: state.seq,
    pending,
    failure: { threadId, action, objective, message },
  };
}

export type GoalActionRowView = {
  /// This thread's own action is in flight.
  busy: boolean;
  /// The action in flight for this thread.
  action: GoalAction | null;
  /// Plain failure for this thread only, else null.
  error: string | null;
  /// The action Try again replays for this thread.
  retryAction: GoalAction | null;
  /// The objective Try again replays for a failed set.
  retryObjective: string | null;
};

export function goalActionRow(
  state: GoalActionState,
  threadId: string,
): GoalActionRowView {
  const pending = state.pending[threadId];
  const failure = state.failure?.threadId === threadId ? state.failure : null;
  return {
    busy: pending !== undefined,
    action: pending?.action ?? null,
    error: failure?.message ?? null,
    retryAction: failure?.action ?? null,
    retryObjective: failure?.objective ?? null,
  };
}
