/// One keyed load lifecycle for a workspace panel. Every request carries a
/// monotonic id and the key (thread or cwd) it reads for, so a reply from an
/// older request or another thread can never paint, clear the spinner, or
/// settle the load state of the panel currently on screen.
export type PanelLoadPhase = "idle" | "loading" | "ready" | "error";

export type PanelLoadState = {
  phase: PanelLoadPhase;
  /// Id of the newest request started; older replies are dropped.
  seq: number;
  /// Key of the newest request while it is in flight, else null.
  pendingKey: string | null;
  /// Key of the newest settled request (success or failure), else null.
  settledKey: string | null;
  /// True when the newest settled request succeeded.
  settledOk: boolean;
  /// Key of the newest successful load; panel data is shown only for this key.
  loadedKey: string | null;
  /// Error detail of the newest settled request when it failed.
  error: string | null;
};

export type PanelLoadBegin = {
  state: PanelLoadState;
  requestId: number;
};

export const INITIAL_PANEL_LOAD: PanelLoadState = {
  phase: "idle",
  seq: 0,
  pendingKey: null,
  settledKey: null,
  settledOk: false,
  loadedKey: null,
  error: null,
};

/// Thread-keyed panels ignore cwd; cwd-keyed panels are the new-thread and
/// checks paths that run before a thread exists.
export function panelLoadKey(threadId: string | null | undefined, cwd: string): string {
  if (threadId) return `thread:${threadId}`;
  const clean = cwd.trim();
  return clean ? `cwd:${clean}` : "default";
}

/// Starts a request for `key` and returns the id its reply must present.
/// A new request always supersedes the previous one, whether it is for the
/// same key or a newly selected thread.
export function beginPanelLoad(
  state: PanelLoadState,
  key: string,
): PanelLoadBegin {
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      phase: "loading",
      seq: requestId,
      pendingKey: key,
      error: null,
    },
  };
}

/// True only while `requestId` is the newest request in flight. A reply that
/// returns false belongs to a superseded or cancelled request and is dropped
/// before it touches panel data, the error line, or the busy flag.
export function isPanelLoadCurrent(
  state: PanelLoadState,
  requestId: number,
): boolean {
  return state.phase === "loading" && state.seq === requestId;
}

export function panelLoadOk(
  state: PanelLoadState,
  requestId: number,
): PanelLoadState {
  if (!isPanelLoadCurrent(state, requestId) || state.pendingKey === null) {
    return state;
  }
  return {
    ...state,
    phase: "ready",
    pendingKey: null,
    settledKey: state.pendingKey,
    settledOk: true,
    loadedKey: state.pendingKey,
    error: null,
  };
}

export function panelLoadFail(
  state: PanelLoadState,
  requestId: number,
  error: string,
): PanelLoadState {
  if (!isPanelLoadCurrent(state, requestId) || state.pendingKey === null) {
    return state;
  }
  return {
    ...state,
    phase: "error",
    pendingKey: null,
    settledKey: state.pendingKey,
    settledOk: false,
    error,
  };
}

/// Drops the newest request because its key is no longer the panel's target.
/// Data already loaded for another key stays available, so returning to that
/// key does not flash a loading line; the sequence still rejects a duplicate
/// reply. With no prior payload the state returns to idle.
export function cancelPanelLoad(
  state: PanelLoadState,
  requestId: number,
): PanelLoadState {
  if (!isPanelLoadCurrent(state, requestId)) return state;
  if (state.loadedKey !== null) {
    return {
      phase: "ready",
      seq: state.seq,
      pendingKey: null,
      settledKey: state.loadedKey,
      settledOk: true,
      loadedKey: state.loadedKey,
      error: null,
    };
  }
  return { ...INITIAL_PANEL_LOAD, seq: state.seq };
}

/// Clears a settled failure while keeping any payload loaded for the same key.
/// With no payload the key is unknown again, so the next effect or open can
/// retry instead of showing a dead empty state.
export function clearPanelLoadError(state: PanelLoadState): PanelLoadState {
  if (state.phase !== "error" || state.error === null) return state;
  if (state.loadedKey !== null) {
    return {
      ...state,
      phase: "ready",
      pendingKey: null,
      settledKey: state.loadedKey,
      settledOk: true,
      error: null,
    };
  }
  return { ...INITIAL_PANEL_LOAD, seq: state.seq };
}

export function resetPanelLoad(state: PanelLoadState): PanelLoadState {
  if (state.phase === "idle" && state.settledKey === null && state.loadedKey === null) {
    return state;
  }
  return { ...INITIAL_PANEL_LOAD, seq: state.seq };
}

export type PanelLoadView = {
  /// The newest request is in flight; the refresh control shows a spinner.
  busy: boolean;
  /// The newest settled request (success or failure) belongs to this key.
  settled: boolean;
  /// Successful data for this key is loaded and may be rendered.
  ready: boolean;
  /// Failure detail for this key, only while that failure is the newest settle.
  error: string | null;
  /// Nothing is loaded for this key yet and the panel should show a loading line.
  loading: boolean;
  /// No request is in flight for this key and no settle covers it, so an effect
  /// or open handler should start one (a switch supersedes an older key).
  needsLoad: boolean;
};

export function panelLoadView(
  state: PanelLoadState,
  key: string,
): PanelLoadView {
  const settled = state.settledKey === key;
  const ready = state.loadedKey === key;
  const error = state.phase === "error" && settled ? state.error : null;
  // Busy belongs to the key whose request is actually in flight: a pending
  // request for another key must never disable this panel's refresh control.
  const pending = state.phase === "loading" && state.pendingKey === key;
  const busy = pending;
  const loading = !ready && error === null && state.phase !== "idle";
  const needsLoad = !settled && !pending;
  return { busy, settled, ready, error, loading, needsLoad };
}
