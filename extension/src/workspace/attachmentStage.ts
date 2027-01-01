/// One explicit lifecycle for composer attachment staging (`attach-stage`).
/// The composer owns one staging batch at a time for its active scope (the
/// open thread, or the project draft): a repeat pick or drop while a batch is
/// in flight is dropped, only the newest request id settles it, a failed
/// batch ends its spinner and shows a plain inline error with Try again that
/// replays the same files, a fresh batch clears the previous failure, and a
/// thread switch or a send clears the pending batch, its failure, and its
/// chips while keeping the request id counter monotonic so a late reply never
/// adds an attachment to the wrong thread.

export type AttachmentStagePending = {
  requestId: number;
  scope: string;
};

export type AttachmentStageFailure = {
  message: string;
  scope: string;
};

export type AttachmentStageState = {
  /// Monotonic id for the newest batch; kept across resets.
  seq: number;
  /// In-flight batch, or null when idle.
  pending: AttachmentStagePending | null;
  /// Newest failure, with the scope Try again replays.
  failure: AttachmentStageFailure | null;
};

export const INITIAL_ATTACHMENT_STAGE: AttachmentStageState = {
  seq: 0,
  pending: null,
  failure: null,
};

/// The composer scope an attachment batch belongs to: the open thread, else
/// the project draft the composer will create a thread in.
export function attachmentStageScope(
  threadId: string | null | undefined,
  cwd: string,
): string {
  const id = (threadId ?? "").trim();
  if (id) return `thread:${id}`;
  const cleanCwd = (cwd ?? "").trim();
  return cleanCwd ? `cwd:${cleanCwd}` : "draft";
}

export type AttachmentStageBegin = {
  started: boolean;
  requestId: number | null;
  state: AttachmentStageState;
};

/// Starts one batch for `scope`. A batch while another is in flight is
/// dropped; a fresh batch clears the previous failure.
export function beginAttachmentStage(
  state: AttachmentStageState,
  scope: string,
): AttachmentStageBegin {
  if (state.pending) return { started: false, requestId: null, state };
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: { requestId, scope },
      failure: null,
    },
  };
}

/// True only while `requestId` is still the newest batch.
export function isAttachmentStageCurrent(
  state: AttachmentStageState,
  requestId: number,
): boolean {
  return state.pending?.requestId === requestId;
}

/// The newest batch landed, so its spinner clears and no failure shows.
export function attachmentStageDone(
  state: AttachmentStageState,
  requestId: number,
): AttachmentStageState {
  if (!isAttachmentStageCurrent(state, requestId)) return state;
  return { seq: state.seq, pending: null, failure: null };
}

/// The newest batch failed, so its spinner clears and the plain error shows
/// in the composer with Try again replaying the same files.
export function attachmentStageFailed(
  state: AttachmentStageState,
  requestId: number,
  message: string,
): AttachmentStageState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  return {
    seq: state.seq,
    pending: null,
    failure: { message, scope: pending.scope },
  };
}

/// A thread switch or a send clears a failure and any pending batch, keeping
/// the request id counter monotonic so a late reply never matches a fresh one.
export function resetAttachmentStage(
  state: AttachmentStageState,
): AttachmentStageState {
  if (state.pending === null && state.failure === null) return state;
  return { seq: state.seq, pending: null, failure: null };
}

export type AttachmentStageView = {
  /// A batch is in flight, so the attach control spins and is disabled.
  busy: boolean;
  /// Plain failure for the batch, else null.
  error: string | null;
  /// The scope Try again replays, else null.
  scope: string | null;
};

export function attachmentStageView(
  state: AttachmentStageState,
): AttachmentStageView {
  return {
    busy: state.pending !== null,
    error: state.failure?.message ?? null,
    scope: state.failure?.scope ?? null,
  };
}
