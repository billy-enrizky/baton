/// One explicit lifecycle for a read-only list that is refreshed on demand:
/// the chooser recent projects and the sidebar thread list. Every begin
/// advances `seq`, so a reply or failure from an older request is dropped
/// before it paints rows, sets an error, clears a newer spinner, or locks the
/// chooser.
export type ListLoadPhase = "idle" | "loading" | "ready" | "error";

export type ListLoadState = {
  phase: ListLoadPhase;
  /// Id of the newest request started; older replies are dropped.
  seq: number;
  /// True once any request settled, so an initial skeleton stays until the
  /// first reply or failure and a later refresh never replaces loaded rows.
  loaded: boolean;
  /// Failure detail of the newest request, only while `phase` is error.
  error: string | null;
};

export type ListLoadBegin = {
  state: ListLoadState;
  requestId: number;
};

export const INITIAL_LIST_LOAD: ListLoadState = {
  phase: "idle",
  seq: 0,
  loaded: false,
  error: null,
};

/// Starts a list read. A new request always supersedes the one in flight,
/// clears a previous failure, and keeps any rows that are already on screen.
export function beginListLoad(state: ListLoadState): ListLoadBegin {
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      phase: "loading",
      seq: requestId,
      error: null,
    },
  };
}

/// True only while `requestId` is the newest request still in flight. A reply
/// that returns false is dropped before it paints rows, shows an error, or
/// clears a newer spinner.
export function isListLoadCurrent(
  state: ListLoadState,
  requestId: number,
): boolean {
  return state.phase === "loading" && state.seq === requestId;
}

/// The newest list read landed.
export function listLoadOk(
  state: ListLoadState,
  requestId: number,
): ListLoadState {
  if (!isListLoadCurrent(state, requestId)) return state;
  return {
    phase: "ready",
    seq: state.seq,
    loaded: true,
    error: null,
  };
}

/// The newest list read failed. A stale failure never sets the error, clears
/// a newer spinner, or reaches a callback such as the chooser helper gate.
export function listLoadFail(
  state: ListLoadState,
  requestId: number,
  error: string,
): ListLoadState {
  if (!isListLoadCurrent(state, requestId)) return state;
  return {
    phase: "error",
    seq: state.seq,
    loaded: true,
    error,
  };
}

/// Clears a settled failure while keeping the loaded flag. Used when a real
/// host request succeeds again after a transport error.
export function clearListLoadError(state: ListLoadState): ListLoadState {
  if (state.phase !== "error" || state.error === null) return state;
  return {
    phase: state.loaded ? "ready" : "idle",
    seq: state.seq,
    loaded: state.loaded,
    error: null,
  };
}

/// Returns to the pre-request idle state; used when boot fails before any
/// list read starts, so no spinner outlives its surface.
export function resetListLoad(state: ListLoadState): ListLoadState {
  if (state.phase === "idle" && !state.loaded && state.error === null) {
    return state;
  }
  return { ...INITIAL_LIST_LOAD, seq: state.seq };
}

export type ListLoadView = {
  /// The newest request is in flight.
  busy: boolean;
  /// A request has settled at least once, so the first-load skeleton is gone.
  loaded: boolean;
  /// Failure detail of the newest request, else null.
  error: string | null;
};

export function listLoadView(state: ListLoadState): ListLoadView {
  return {
    busy: state.phase === "loading",
    loaded: state.loaded,
    error: state.phase === "error" ? state.error : null,
  };
}
