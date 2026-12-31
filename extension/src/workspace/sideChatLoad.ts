/// One sequenced load lifecycle for the side chat panel. Every Side click and
/// close advances `seq`, so a reply that belongs to an earlier side chat can
/// never paint its messages into the newer chat or clear the newer spinner.
export type SideChatPhase = "closed" | "loading" | "ready" | "error";

export type SideChatState = {
  phase: SideChatPhase;
  /// Id of the newest request started; older replies are dropped.
  seq: number;
  /// Thread the side chat shows; null while closed.
  threadId: string | null;
  /// Failure detail for the newest failed load, only while `phase` is error.
  error: string | null;
};

export type SideChatBegin = {
  state: SideChatState;
  requestId: number;
};

export const INITIAL_SIDE_CHAT: SideChatState = {
  phase: "closed",
  seq: 0,
  threadId: null,
  error: null,
};

/// Opens a side chat and clears the previous failure. A second open
/// supersedes the first while it is still loading.
export function beginSideChatOpen(
  state: SideChatState,
  threadId: string,
): SideChatBegin {
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      phase: "loading",
      seq: requestId,
      threadId,
      error: null,
    },
  };
}

/// True only while `requestId` is the newest side chat load still in flight.
/// A reply that returns false is dropped before it paints messages, raises an
/// error, or clears another side chat's spinner.
export function isSideChatCurrent(
  state: SideChatState,
  requestId: number,
): boolean {
  return state.phase === "loading" && state.seq === requestId;
}

/// The messages page for the newest open landed.
export function sideChatLoaded(
  state: SideChatState,
  requestId: number,
): SideChatState {
  if (!isSideChatCurrent(state, requestId)) return state;
  return { ...state, phase: "ready", error: null };
}

/// The newest open failed. Only that request may turn the loading line into
/// an error; a stale failure never clears a newer spinner.
export function sideChatFailed(
  state: SideChatState,
  requestId: number,
  error: string,
): SideChatState {
  if (!isSideChatCurrent(state, requestId)) return state;
  return { ...state, phase: "error", error };
}

/// Closes the side chat and invalidates any in-flight load, so a reply that
/// lands after the close cannot reopen it or paint messages.
export function closeSideChat(state: SideChatState): SideChatState {
  if (state.phase === "closed" && state.threadId === null) return state;
  return { ...INITIAL_SIDE_CHAT, seq: state.seq + 1 };
}

/// Closes the side chat only when its own thread was deleted; deleting any
/// other thread leaves the open side chat alone.
export function sideChatThreadDeleted(
  state: SideChatState,
  threadId: string,
): SideChatState {
  if (state.threadId !== threadId) return state;
  return closeSideChat(state);
}

export type SideChatView = {
  /// A side chat thread is selected and the panel surface is shown.
  open: boolean;
  /// The newest open is in flight; the loading line and spinner show.
  busy: boolean;
  /// The newest open settled with messages for the selected thread.
  ready: boolean;
  /// Failure detail for the selected thread, else null.
  error: string | null;
  /// Thread the side chat shows, else null.
  threadId: string | null;
};

export function sideChatView(state: SideChatState): SideChatView {
  return {
    open: state.threadId !== null,
    busy: state.phase === "loading",
    ready: state.phase === "ready",
    error: state.phase === "error" ? state.error : null,
    threadId: state.threadId,
  };
}
