/// One explicit lifecycle for the Agents session list and its local session
/// imports. The list read and the import are separate phases because they
/// start from different controls: a Refresh or Agents auto-load never clears
/// an import spinner, and an import reply never settles a list read. Both
/// advance their own sequence, so a reply from an older request is dropped
/// before it paints sessions, clears a spinner, or opens a thread.

export type SessionListPhase = "idle" | "loading" | "ready" | "error";
export type SessionImportPhase = "idle" | "importing" | "error";

export type SessionListState = {
  phase: SessionListPhase;
  /// Id of the newest list request; older replies are dropped.
  seq: number;
  /// Failure detail of the newest list read, only while `phase` is error.
  error: string | null;
};

export type SessionImportState = {
  phase: SessionImportPhase;
  /// Id of the newest import request; older replies are dropped.
  seq: number;
  /// Session key the newest import is awaiting (importing) or failed on (error).
  key: string | null;
  /// Failure detail of the newest import, only while `phase` is error.
  error: string | null;
  /// Resume panel generation that started this import, or null when the row
  /// was not clicked in the resume panel. Success closes that panel only if
  /// it is still the same open panel.
  resumeSeq: number | null;
};

export type SessionResumeState = {
  open: boolean;
  /// Bumped on every open and close, so an import that started before a
  /// reopen cannot close the panel it does not own.
  seq: number;
};

export type SessionLoadState = {
  list: SessionListState;
  import: SessionImportState;
  resume: SessionResumeState;
};

export type SessionListBegin = {
  state: SessionLoadState;
  requestId: number;
};

export type SessionImportBegin = {
  state: SessionLoadState;
  requestId: number;
};

export const INITIAL_SESSION_LOAD: SessionLoadState = {
  list: { phase: "idle", seq: 0, error: null },
  import: { phase: "idle", seq: 0, key: null, error: null, resumeSeq: null },
  resume: { open: false, seq: 0 },
};

export function sessionKey(session: {
  provider: string;
  native_session_id: string;
}): string {
  return `${session.provider}:${session.native_session_id}`;
}

/// Starts a list read; any earlier list read is superseded. The list spinner
/// clears a previous list failure, and the reply of an older read is dropped.
export function beginSessionList(state: SessionLoadState): SessionListBegin {
  const requestId = state.list.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      list: { phase: "loading", seq: requestId, error: null },
    },
  };
}

/// True only while `requestId` is the newest list read still in flight. A
/// reply that returns false is dropped before it paints sessions, raises an
/// error, or clears a newer spinner.
export function isSessionListCurrent(
  state: SessionLoadState,
  requestId: number,
): boolean {
  return state.list.phase === "loading" && state.list.seq === requestId;
}

/// The newest list read landed.
export function sessionListLoaded(
  state: SessionLoadState,
  requestId: number,
): SessionLoadState {
  if (!isSessionListCurrent(state, requestId)) return state;
  return { ...state, list: { ...state.list, phase: "ready", error: null } };
}

/// The newest list read failed. Only that read may turn the list spinner into
/// an inline error; a stale failure never clears a newer spinner.
export function sessionListFailed(
  state: SessionLoadState,
  requestId: number,
  error: string,
): SessionLoadState {
  if (!isSessionListCurrent(state, requestId)) return state;
  return { ...state, list: { ...state.list, phase: "error", error } };
}

/// Starts an import for `key`. Clicking the row that is already importing is
/// ignored so a double click never sends two imports; clicking another row
/// supersedes the older import and drops its late reply.
export function beginSessionImport(
  state: SessionLoadState,
  key: string,
  fromResume: boolean,
): SessionImportBegin | null {
  if (state.import.phase === "importing" && state.import.key === key) return null;
  const requestId = state.import.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      import: {
        phase: "importing",
        seq: requestId,
        key,
        error: null,
        resumeSeq: fromResume && state.resume.open ? state.resume.seq : null,
      },
    },
  };
}

/// True only while `requestId` is the newest import still in flight. A reply
/// that returns false belongs to a superseded import and is dropped before it
/// opens a thread, shows an error, or clears a newer spinner.
export function isSessionImportCurrent(
  state: SessionLoadState,
  requestId: number,
): boolean {
  return state.import.phase === "importing" && state.import.seq === requestId;
}

/// The newest import landed and is about to open its thread. The import
/// spinner clears, and the resume panel closes only when it is still the open
/// panel that started the import.
export function sessionImportDone(
  state: SessionLoadState,
  requestId: number,
): SessionLoadState {
  if (!isSessionImportCurrent(state, requestId)) return state;
  const closeResume =
    state.import.resumeSeq !== null &&
    state.resume.open &&
    state.resume.seq === state.import.resumeSeq;
  return {
    ...state,
    import: { phase: "idle", seq: state.import.seq, key: null, error: null, resumeSeq: null },
    resume: closeResume
      ? { open: false, seq: state.resume.seq + 1 }
      : state.resume,
  };
}

/// The newest import failed: the row spinner clears and the plain error shows
/// inline for that row with a retry. A stale failure never clears the newer
/// import's spinner or error.
export function sessionImportFailed(
  state: SessionLoadState,
  requestId: number,
  error: string,
): SessionLoadState {
  if (!isSessionImportCurrent(state, requestId)) return state;
  return {
    ...state,
    import: { ...state.import, phase: "error", error },
  };
}

/// Opens the sidebar resume panel. The generation bumps even when already
/// open, so an import that started before this open no longer owns the panel.
export function openSessionResume(state: SessionLoadState): SessionLoadState {
  return { ...state, resume: { open: true, seq: state.resume.seq + 1 } };
}

/// Closes the sidebar resume panel; bumping the generation makes a later
/// reopen a fresh panel that an older import cannot close.
export function closeSessionResume(state: SessionLoadState): SessionLoadState {
  if (!state.resume.open) return state;
  return { ...state, resume: { open: false, seq: state.resume.seq + 1 } };
}

export type SessionLoadView = {
  /// The newest list read is in flight; the loading line and spinner show.
  listBusy: boolean;
  /// The newest list read settled successfully.
  listReady: boolean;
  /// Failure detail of the newest list read, else null.
  listError: string | null;
  /// Key of the session being imported, else null.
  importingKey: string | null;
  /// Key of the session whose import failed, else null.
  importErrorKey: string | null;
  /// Failure detail of the newest import, else null.
  importError: string | null;
  /// Sidebar resume panel is open.
  resumeOpen: boolean;
};

export function sessionLoadView(state: SessionLoadState): SessionLoadView {
  return {
    listBusy: state.list.phase === "loading",
    listReady: state.list.phase === "ready",
    listError: state.list.phase === "error" ? state.list.error : null,
    importingKey: state.import.phase === "importing" ? state.import.key : null,
    importErrorKey: state.import.phase === "error" ? state.import.key : null,
    importError: state.import.phase === "error" ? state.import.error : null,
    resumeOpen: state.resume.open,
  };
}
