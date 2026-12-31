/// One explicit lifecycle for the sidebar Settle (archive) and Unsettle
/// (unarchive) row actions. Each row owns at most one request: a repeat click
/// on a row that is still working is dropped, another row can settle while
/// the first is in flight, and a reply is checked against the row's newest
/// request id before it clears that row's spinner or sets an error under that
/// row. Whether the workspace resets after archiving is decided by the caller
/// from the active thread at reply time, never from the click.

export type ThreadArchiveRequest = {
  requestId: number;
  threadId: string;
  archive: boolean;
};

export type ThreadArchiveFailure = {
  threadId: string;
  message: string;
};

export type ThreadArchiveState = {
  /// Monotonic id for the newest request across all rows.
  seq: number;
  /// In-flight request per thread id.
  pending: Record<string, ThreadArchiveRequest>;
  /// Only the newest failure is kept, keyed to its row.
  failure: ThreadArchiveFailure | null;
};

export const INITIAL_THREAD_ARCHIVE: ThreadArchiveState = {
  seq: 0,
  pending: {},
  failure: null,
};

export type ThreadArchiveBegin = {
  started: boolean;
  requestId: number | null;
  state: ThreadArchiveState;
};

/// Starts settling or restoring one row. A repeat click on the row that is
/// already working is dropped; another row starts its own request without
/// clearing the first row's spinner.
export function beginThreadArchive(
  state: ThreadArchiveState,
  threadId: string,
  archive: boolean,
): ThreadArchiveBegin {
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
        [threadId]: { requestId, threadId, archive },
      },
      failure: null,
    },
  };
}

/// True only while `requestId` is still the newest request for its row.
export function isThreadArchiveCurrent(
  state: ThreadArchiveState,
  threadId: string,
  requestId: number,
): boolean {
  return state.pending[threadId]?.requestId === requestId;
}

/// The newest reply for this row landed, so its spinner clears.
export function threadArchiveDone(
  state: ThreadArchiveState,
  threadId: string,
  requestId: number,
): ThreadArchiveState {
  if (!isThreadArchiveCurrent(state, threadId, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[threadId];
  return { ...state, pending };
}

/// The newest failure for this row landed, so its spinner clears and the
/// plain error shows under that row only.
export function threadArchiveFailed(
  state: ThreadArchiveState,
  threadId: string,
  requestId: number,
  message: string,
): ThreadArchiveState {
  if (!isThreadArchiveCurrent(state, threadId, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[threadId];
  return { seq: state.seq, pending, failure: { threadId, message } };
}

export type ThreadArchiveRowView = {
  /// This row's own request is in flight.
  busy: boolean;
  /// The pending request settles this row.
  archive: boolean;
  /// Plain failure for this row only, else null.
  error: string | null;
};

export function threadArchiveRow(
  state: ThreadArchiveState,
  threadId: string,
): ThreadArchiveRowView {
  const pending = state.pending[threadId];
  return {
    busy: pending !== undefined,
    archive: pending?.archive ?? false,
    error: state.failure?.threadId === threadId ? state.failure.message : null,
  };
}
