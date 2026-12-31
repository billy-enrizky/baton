import type { TaskStart } from "./tasks";

/// One explicit lifecycle for the Tasks page Start task action (`task-start`).
/// Each task row (its task key) owns at most one in-flight start: a repeat
/// click on a task that is already starting is dropped, another task starts
/// independently without clearing the first task's spinner or failure, only the
/// newest request id for a task clears its spinner or shows its error, and a
/// failure stays on its own row with Try again until that task starts again.
/// The failure keeps the target the user asked for so Try again replays that
/// task even after a Refresh changes the listing.

export type TaskStartRequest = {
  requestId: number;
  key: string;
  target: TaskStart;
};

export type TaskStartFailure = {
  key: string;
  target: TaskStart;
  message: string;
};

export type TaskStartState = {
  /// Monotonic id for the newest request across every task.
  seq: number;
  /// In-flight start per task key.
  pending: Record<string, TaskStartRequest>;
  /// Failure per task key.
  failures: Record<string, TaskStartFailure>;
};

export const INITIAL_TASK_START: TaskStartState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type TaskStartBegin = {
  started: boolean;
  requestId: number | null;
  state: TaskStartState;
};

/// Starts one task. A repeat click on the task that is already starting is
/// dropped; another task starts its own request without clearing the first
/// task's spinner or failure.
export function beginTaskStart(
  state: TaskStartState,
  key: string,
  target: TaskStart,
): TaskStartBegin {
  if (state.pending[key]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [key]: { requestId, key, target },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its task.
export function isTaskStartCurrent(
  state: TaskStartState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest start for this task landed, so its spinner clears.
export function taskStartDone(
  state: TaskStartState,
  key: string,
  requestId: number,
): TaskStartState {
  if (!isTaskStartCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this task landed, so its spinner clears, the plain
/// error shows on that task only, and Try again replays the target the user
/// asked for.
export function taskStartFailed(
  state: TaskStartState,
  key: string,
  requestId: number,
  message: string,
): TaskStartState {
  if (!isTaskStartCurrent(state, key, requestId)) return state;
  const request = state.pending[key];
  if (!request) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: {
        key,
        target: request.target,
        message,
      },
    },
  };
}

export type TaskStartRowView = {
  /// This task has a start request in flight.
  busy: boolean;
  /// Plain failure for this task only, else null.
  error: string | null;
  /// The target Try again replays for this task.
  retryTarget: TaskStart | null;
};

export function taskStartRow(
  state: TaskStartState,
  key: string,
): TaskStartRowView {
  const pending = state.pending[key];
  const failure = state.failures[key] ?? null;
  return {
    busy: pending !== undefined,
    error: failure?.message ?? null,
    retryTarget: failure?.target ?? null,
  };
}
