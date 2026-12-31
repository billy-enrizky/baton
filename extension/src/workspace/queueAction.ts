/// One explicit lifecycle for the queue controls (`queue-clear`, `queue-delete`,
/// `queue-edit`). Each queued row owns at most one in-flight action and its own
/// failure; the Clear queue button owns the page key the same way. A repeat
/// click on a key that is already working is dropped, another row can act
/// while the first is still working, only the newest request for a key clears
/// its spinner or shows its error, and a failure stays on its own row with Try
/// again until that row acts again.

export type QueueAction = "clear" | "delete" | "edit";

/// Queued message ids are numbers, so the page key cannot collide with a row.
export const QUEUE_PAGE_KEY = "page";

export function queueEntryKey(id: number): string {
  return `entry:${id}`;
}

export type QueueActionRequest = {
  requestId: number;
  key: string;
  action: QueueAction;
};

export type QueueActionFailure = {
  key: string;
  action: QueueAction;
  message: string;
};

export type QueueActionState = {
  /// Monotonic id for the newest request across every key.
  seq: number;
  /// In-flight request per queued row or `QUEUE_PAGE_KEY`.
  pending: Record<string, QueueActionRequest>;
  /// Failure per queued row or `QUEUE_PAGE_KEY`.
  failures: Record<string, QueueActionFailure>;
};

export const INITIAL_QUEUE_ACTION: QueueActionState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type QueueActionBegin = {
  started: boolean;
  requestId: number | null;
  state: QueueActionState;
};

/// Starts one row or page action. A repeat click on the key that is already
/// working is dropped; another key starts its own request without clearing the
/// first key's spinner or failure.
export function beginQueueAction(
  state: QueueActionState,
  key: string,
  action: QueueAction,
): QueueActionBegin {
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
        [key]: { requestId, key, action },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its key.
export function isQueueActionCurrent(
  state: QueueActionState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest reply for this key landed, so its spinner clears.
export function queueActionDone(
  state: QueueActionState,
  key: string,
  requestId: number,
): QueueActionState {
  if (!isQueueActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this key landed, so its spinner clears and the plain
/// error shows on that row only.
export function queueActionFailed(
  state: QueueActionState,
  key: string,
  requestId: number,
  action: QueueAction,
  message: string,
): QueueActionState {
  if (!isQueueActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, action, message },
    },
  };
}

export type QueueActionRowView = {
  /// This row (or the page) has an action in flight.
  busy: boolean;
  /// The action in flight for this row or the page.
  action: QueueAction | null;
  /// Plain failure for this row only, else null.
  error: string | null;
  /// The action Try again replays for this row: a failed remove stays a
  /// remove and a failed save stays a save, whatever the row shows now.
  retryAction: QueueAction | null;
};

export function queueActionRow(
  state: QueueActionState,
  key: string,
): QueueActionRowView {
  const pending = state.pending[key];
  const failure = state.failures[key] ?? null;
  return {
    busy: pending !== undefined,
    action: pending?.action ?? null,
    error: failure?.message ?? null,
    retryAction: failure?.action ?? null,
  };
}
