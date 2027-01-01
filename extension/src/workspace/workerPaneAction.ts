/// One explicit lifecycle for the worker pane's actions: Keep open, Stop, and
/// Send or Queue prompt. Every action owns its own key: at most one request is
/// in flight for an action, only the newest request id settles it, a failure
/// keeps the exact payload Try again replays (same task, text, command, and
/// idempotency key, so a request that actually landed is replayed instead of
/// sent twice), and switching task or thread clears pending and failures while
/// keeping `seq` monotonic so a late reply cannot paint the next worker.

export type WorkerPaneAction = "keep" | "stop" | "send";

export type WorkerPanePayload =
  | { kind: "keep"; taskId: string }
  | { kind: "stop"; threadId: string; idempotencyKey: string }
  | {
      kind: "send";
      threadId: string;
      text: string;
      running: boolean;
      idempotencyKey: string;
    };

export function workerPaneActionKey(action: WorkerPaneAction): string {
  return action;
}

/// The task and thread on screen, compared against the payload a reply
/// carries. A reply settles only while its task is still the pane's task
/// (Keep open) or its thread is still the pane's thread (Stop, Send/Queue),
/// so a reply that lands between a thread switch and the reset effect never
/// paints the next worker.
export type WorkerPaneScope = {
  taskId: string;
  threadId: string;
};

export function workerPanePayloadInScope(
  payload: WorkerPanePayload,
  scope: WorkerPaneScope,
): boolean {
  if (payload.kind === "keep") return scope.taskId === payload.taskId;
  return scope.threadId === payload.threadId;
}

export type WorkerPaneActionRequest = {
  requestId: number;
  key: string;
  action: WorkerPaneAction;
  payload: WorkerPanePayload;
};

export type WorkerPaneActionFailure = {
  key: string;
  action: WorkerPaneAction;
  message: string;
  payload: WorkerPanePayload;
};

export type WorkerPaneActionState = {
  /// Monotonic id across every action, reset, and retry.
  seq: number;
  pending: Record<string, WorkerPaneActionRequest>;
  failures: Record<string, WorkerPaneActionFailure>;
};

export const INITIAL_WORKER_PANE_ACTION: WorkerPaneActionState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type WorkerPaneActionBegin = {
  started: boolean;
  requestId: number | null;
  state: WorkerPaneActionState;
};

/// Starts one action. A repeat click on the action that is already working is
/// dropped; another action keeps its own spinner and failure untouched.
export function beginWorkerPaneAction(
  state: WorkerPaneActionState,
  payload: WorkerPanePayload,
): WorkerPaneActionBegin {
  const key = workerPaneActionKey(payload.kind);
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
        [key]: { requestId, key, action: payload.kind, payload },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its action.
export function isWorkerPaneActionCurrent(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
  requestId: number,
): boolean {
  return (
    state.pending[workerPaneActionKey(action)]?.requestId === requestId
  );
}

/// The newest reply for this action landed, so its spinner clears.
export function workerPaneActionDone(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
  requestId: number,
): WorkerPaneActionState {
  const key = workerPaneActionKey(action);
  if (state.pending[key]?.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this action landed, so its spinner clears and the
/// plain error shows beside that action only. The failure keeps the pending
/// request's payload, not the current draft, so Try again replays exactly
/// what failed.
export function workerPaneActionFailed(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
  requestId: number,
  message: string,
): WorkerPaneActionState {
  const key = workerPaneActionKey(action);
  const request = state.pending[key];
  if (!request || request.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: {
        key,
        action,
        message,
        payload: request.payload,
      },
    },
  };
}

export type WorkerPaneActionRetry = {
  requestId: number;
  payload: WorkerPanePayload;
  state: WorkerPaneActionState;
} | null;

/// Starts one new request that replays the failed action's exact payload.
export function retryWorkerPaneAction(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
): WorkerPaneActionRetry {
  const failure = state.failures[workerPaneActionKey(action)];
  if (!failure) return null;
  const began = beginWorkerPaneAction(state, failure.payload);
  if (!began.started || began.requestId === null) return null;
  return {
    requestId: began.requestId,
    payload: failure.payload,
    state: began.state,
  };
}

/// Editing the draft clears only the Send prompt failure, leaving another
/// action's spinner and failure untouched.
export function clearWorkerPaneActionFailure(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
): WorkerPaneActionState {
  const key = workerPaneActionKey(action);
  if (!state.failures[key]) return state;
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, failures };
}

export type WorkerPaneActionView = {
  /// This action has a request in flight.
  busy: boolean;
  /// Plain failure for this action only, else null.
  error: string | null;
  /// The payload Try again replays for this action.
  retryPayload: WorkerPanePayload | null;
};

export function workerPaneActionView(
  state: WorkerPaneActionState,
  action: WorkerPaneAction,
): WorkerPaneActionView {
  const key = workerPaneActionKey(action);
  const request = state.pending[key];
  const failure = state.failures[key];
  return {
    busy: request !== undefined,
    error: failure?.message ?? null,
    retryPayload: failure?.payload ?? null,
  };
}

/// Task or thread switch: drops every pending request and failure but keeps
/// `seq` monotonic so a reply for the previous worker can never settle a new
/// one.
export function resetWorkerPaneActions(
  state: WorkerPaneActionState,
): WorkerPaneActionState {
  if (
    Object.keys(state.pending).length === 0 &&
    Object.keys(state.failures).length === 0
  ) {
    return state;
  }
  return { seq: state.seq, pending: {}, failures: {} };
}
