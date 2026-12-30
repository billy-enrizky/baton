/// One explicit open-and-load lifecycle for the transcript. Every direct
/// open, history or imported resolve, and reset advances `seq`, so a reply
/// that belongs to an earlier open can never paint a transcript, clear the
/// current spinner, or clear a pending open that belongs to a newer request.
export type TranscriptLoadPhase =
  | "idle"
  | "opening"
  | "loading"
  | "ready"
  | "error";

/// The phase a pending history or imported open falls back to when it fails;
/// `opening` itself never resumes into `opening`.
export type TranscriptRestPhase = Exclude<TranscriptLoadPhase, "opening">;

export type TranscriptLoadState = {
  phase: TranscriptLoadPhase;
  /// Phase the transcript returns to when the pending open clears.
  resume: TranscriptRestPhase;
  /// Id of the newest open request; older replies are dropped.
  seq: number;
  /// Thread whose transcript is on screen; null in a draft.
  threadId: string | null;
  /// History or imported thread id being resolved before its summary exists.
  pendingId: string | null;
};

export type TranscriptLoadBegin = {
  state: TranscriptLoadState;
  requestId: number;
};

export const INITIAL_TRANSCRIPT_LOAD: TranscriptLoadState = {
  phase: "idle",
  resume: "idle",
  seq: 0,
  threadId: null,
  pendingId: null,
};

/// Opens a thread whose summary is already on hand (a sidebar row or a
/// restored thread). Any pending history resolve is superseded, so its late
/// reply can no longer switch the transcript back.
export function beginTranscriptOpen(
  state: TranscriptLoadState,
  threadId: string,
): TranscriptLoadBegin {
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      phase: "loading",
      resume: "loading",
      seq: requestId,
      threadId,
      pendingId: null,
    },
  };
}

/// Resolves a history or imported thread id before its summary exists. The
/// transcript already on screen stays visible behind the pending line, and a
/// second resolve supersedes the first.
export function beginTranscriptResolve(
  state: TranscriptLoadState,
  pendingId: string,
): TranscriptLoadBegin {
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      phase: "opening",
      resume: state.phase === "opening" ? state.resume : state.phase,
      seq: requestId,
      pendingId,
    },
  };
}

/// True only while `requestId` is the newest open still waiting for a reply.
/// A resolve or open reply that returns false is dropped before it switches
/// the thread, paints a transcript, or clears another request's pending line.
export function isTranscriptOpenCurrent(
  state: TranscriptLoadState,
  requestId: number,
): boolean {
  return (
    (state.phase === "opening" || state.phase === "loading") &&
    state.seq === requestId
  );
}

/// The first messages page for `threadId` landed. A reply for another thread
/// never settles this load; a reply that lands while a history resolve is
/// pending settles the transcript underneath it.
export function transcriptLoaded(
  state: TranscriptLoadState,
  threadId: string,
): TranscriptLoadState {
  if (state.threadId !== threadId) return state;
  if (state.phase === "loading") {
    return { ...state, phase: "ready", resume: "ready" };
  }
  if (state.phase === "opening" && state.resume === "loading") {
    return { ...state, resume: "ready" };
  }
  return state;
}

/// A non-transport messages error ends the load instead of leaving the
/// loading line and its spinner on screen forever.
export function transcriptLoadFailed(
  state: TranscriptLoadState,
  threadId: string,
): TranscriptLoadState {
  if (state.threadId !== threadId) return state;
  if (state.phase === "loading") {
    return { ...state, phase: "error", resume: "error" };
  }
  if (state.phase === "opening" && state.resume === "loading") {
    return { ...state, resume: "error" };
  }
  return state;
}

/// A history or imported resolve failed (missing thread or request error).
/// Only the newest resolve clears its own pending line; the transcript that
/// was already on screen stays put.
export function transcriptResolveFailed(
  state: TranscriptLoadState,
  requestId: number,
): TranscriptLoadState {
  if (state.seq !== requestId || state.phase !== "opening") return state;
  return { ...state, phase: state.resume, pendingId: null };
}

/// A new thread clears the transcript; the bumped sequence guard drops any
/// reply that was still in flight for the thread that was on screen.
export function resetTranscriptLoad(
  state: TranscriptLoadState,
): TranscriptLoadState {
  if (
    state.phase === "idle" &&
    state.threadId === null &&
    state.pendingId === null
  ) {
    return state;
  }
  return { ...INITIAL_TRANSCRIPT_LOAD, seq: state.seq + 1 };
}

export type TranscriptLoadView = {
  /// A history or imported thread id is resolving; the opening line shows.
  opening: boolean;
  /// The current thread's first messages page is in flight.
  loading: boolean;
  /// A spinner belongs on the transcript: the opening line or loading line.
  busy: boolean;
  /// Pending history or imported thread id, for the row spinner.
  pendingId: string | null;
};

export function transcriptLoadView(state: TranscriptLoadState): TranscriptLoadView {
  const opening = state.phase === "opening";
  const loading = state.phase === "loading";
  return {
    opening,
    loading,
    busy: opening || loading,
    pendingId: state.pendingId,
  };
}
