/// One explicit lifecycle for the Changes panel review notes actions
/// (`review-note-add`, `review-note-delete`, `review-note-send`). Every note
/// owns its own delete request and failure, the note composer owns the add
/// request, and the review bar owns the send request, so one note's delete
/// never disables, clears, or speaks for another note or for Send.

export type ReviewActionKind = "add" | "delete" | "send";

export const REVIEW_PAGE_KEY = "page";
export const REVIEW_COMPOSER_KEY = "composer";

export function reviewNoteKey(id: number): string {
  return `note:${id}`;
}

export type ReviewActionRequest = {
  requestId: number;
  key: string;
  kind: ReviewActionKind;
};

export type ReviewActionFailure = {
  key: string;
  kind: ReviewActionKind;
  message: string;
  noteId: number | null;
};

export type ReviewActionState = {
  /// Monotonic id for the newest request across every key.
  seq: number;
  /// In-flight request per note, composer, or review bar.
  pending: Record<string, ReviewActionRequest>;
  /// Failure per note, composer, or review bar.
  failures: Record<string, ReviewActionFailure>;
  /// The last "sent review notes" notice; `null` hides it.
  notice: string | null;
};

export const INITIAL_REVIEW_ACTION: ReviewActionState = {
  seq: 0,
  pending: {},
  failures: {},
  notice: null,
};

export type ReviewActionBegin = {
  started: boolean;
  requestId: number | null;
  state: ReviewActionState;
};

/// Starts one note delete, a note add, or a send. A repeat action on a key
/// that is already working is dropped; another key starts its own request
/// without clearing the first key's spinner or failure.
export function beginReviewAction(
  state: ReviewActionState,
  key: string,
  kind: ReviewActionKind,
): ReviewActionBegin {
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
        [key]: { requestId, key, kind },
      },
      failures,
      notice: kind === "send" ? null : state.notice,
    },
  };
}

/// True only while `requestId` is still the newest request for its key.
export function isReviewActionCurrent(
  state: ReviewActionState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest success reply for this key landed, so its spinner clears.
export function reviewActionDone(
  state: ReviewActionState,
  key: string,
  requestId: number,
  notice?: string,
): ReviewActionState {
  if (!isReviewActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return {
    ...state,
    pending,
    failures,
    notice: notice === undefined ? state.notice : notice,
  };
}

/// The newest failure for this key landed, so its spinner clears and the plain
/// error shows on that note, composer, or the review bar only.
export function reviewActionFailed(
  state: ReviewActionState,
  key: string,
  requestId: number,
  kind: ReviewActionKind,
  message: string,
  noteId: number | null = null,
): ReviewActionState {
  if (!isReviewActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    ...state,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, kind, message, noteId },
    },
  };
}

export type ReviewActionRow = {
  busy: boolean;
  failure: ReviewActionFailure | null;
};

export function reviewActionRow(
  state: ReviewActionState,
  key: string,
): ReviewActionRow {
  return {
    busy: state.pending[key] !== undefined,
    failure: state.failures[key] ?? null,
  };
}
