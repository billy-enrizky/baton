/// One explicit model for editing the open file preview and the New file
/// form. The preview editor advances `seq` on every open and close so a save
/// or delete reply for an earlier preview can never rewrite the newer preview
/// or close it; the save and delete buttons advance `requestId` so a double
/// click sends one request. The New file form keeps its own sequence so a
/// reply for a closed form cannot close a reopened one.

export type FileEditPhase =
  | "view"
  | "editing"
  | "saving"
  | "save-error"
  | "confirm-delete"
  | "deleting"
  | "delete-error";

export type FileEditorState = {
  /// Path of the preview on screen; null while no preview is open.
  path: string | null;
  /// SHA-256 of the text the preview opened with; null when read-only.
  sha256: string | null;
  /// True when the host says this text file can be rewritten in the editor.
  editable: boolean;
  phase: FileEditPhase;
  /// The text the preview started with, restored when an edit is cancelled.
  baseline: string;
  /// The text the editor shows; equals baseline while viewing.
  draft: string;
  error: string | null;
  /// Id of the newest save or delete request; older replies are dropped.
  requestId: number;
  /// Bumped on every open and close; replies for another preview are dropped.
  seq: number;
};

export type FileSaveRequest = {
  requestId: number;
  seq: number;
  path: string;
  sha256: string;
  text: string;
};

export type FileDeleteRequest = {
  requestId: number;
  seq: number;
  path: string;
  sha256: string;
};

export type FileEditorOpen = {
  path: string;
  text: string;
  sha256: string | null;
  editable: boolean;
};

export const INITIAL_FILE_EDITOR: FileEditorState = {
  path: null,
  sha256: null,
  editable: false,
  phase: "view",
  baseline: "",
  draft: "",
  error: null,
  requestId: 0,
  seq: 0,
};

/// Shows a freshly read preview in view mode and invalidates any save or
/// delete reply still in flight for the previous preview.
export function openFileEditor(
  state: FileEditorState,
  preview: FileEditorOpen,
): FileEditorState {
  return {
    path: preview.path,
    sha256: preview.sha256,
    editable: preview.editable,
    phase: "view",
    baseline: preview.text,
    draft: preview.text,
    error: null,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

/// Closes the preview and drops any in-flight save or delete reply.
export function closeFileEditor(state: FileEditorState): FileEditorState {
  if (state.path === null && state.phase === "view") return state;
  return {
    ...INITIAL_FILE_EDITOR,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

export function fileEditorEditable(state: FileEditorState): boolean {
  return state.path !== null && state.sha256 !== null && state.editable;
}

/// Any preview with a revision can be deleted, including images and large
/// files that cannot be edited as text.
export function fileEditorDeletable(state: FileEditorState): boolean {
  return state.path !== null && state.sha256 !== null;
}

/// Enters edit mode only from the view phase of an editable preview.
export function beginFileEdit(state: FileEditorState): FileEditorState {
  if (state.phase !== "view" || !fileEditorEditable(state)) return state;
  return { ...state, phase: "editing", draft: state.baseline, error: null };
}

/// Updates the draft while editing or after a failed save. Typing clears the
/// old save error.
export function updateFileDraft(
  state: FileEditorState,
  draft: string,
): FileEditorState {
  if (state.phase !== "editing" && state.phase !== "save-error") return state;
  return { ...state, phase: "editing", draft, error: null };
}

/// Leaves edit mode without saving and restores the opened text. Cancel is
/// ignored while a save is in flight.
export function cancelFileEdit(state: FileEditorState): FileEditorState {
  if (state.phase !== "editing" && state.phase !== "save-error") return state;
  return { ...state, phase: "view", draft: state.baseline, error: null };
}

/// Starts one save; a second click while saving is dropped.
export function beginFileSave(state: FileEditorState): {
  request: FileSaveRequest;
  state: FileEditorState;
} | null {
  if (state.phase !== "editing" && state.phase !== "save-error") return null;
  if (state.path === null || state.sha256 === null) return null;
  const requestId = state.requestId + 1;
  const request: FileSaveRequest = {
    requestId,
    seq: state.seq,
    path: state.path,
    sha256: state.sha256,
    text: state.draft,
  };
  return {
    request,
    state: { ...state, phase: "saving", error: null, requestId },
  };
}

export function isFileSaveCurrent(
  state: FileEditorState,
  request: FileSaveRequest,
): boolean {
  return (
    state.phase === "saving" &&
    state.seq === request.seq &&
    state.requestId === request.requestId
  );
}

/// The newest save landed: the preview text becomes the new baseline and
/// revision, and the editor returns to view mode.
export function fileSaveDone(
  state: FileEditorState,
  request: FileSaveRequest,
  text: string,
  sha256: string,
): FileEditorState {
  if (!isFileSaveCurrent(state, request)) return state;
  return {
    ...state,
    phase: "view",
    baseline: text,
    draft: text,
    sha256,
    error: null,
  };
}

/// The newest save failed: the draft stays on screen with the plain error.
export function fileSaveFailed(
  state: FileEditorState,
  request: FileSaveRequest,
  error: string,
): FileEditorState {
  if (!isFileSaveCurrent(state, request)) return state;
  return { ...state, phase: "save-error", error };
}

/// Opens the inline delete confirmation from the view or delete-error phase.
export function promptFileDelete(state: FileEditorState): FileEditorState {
  if (state.phase !== "view" && state.phase !== "delete-error") return state;
  if (!fileEditorDeletable(state)) return state;
  return { ...state, phase: "confirm-delete", error: null };
}

export function cancelFileDelete(state: FileEditorState): FileEditorState {
  if (state.phase !== "confirm-delete" && state.phase !== "delete-error") {
    return state;
  }
  return { ...state, phase: "view", error: null };
}

/// Confirms the delete and starts one request; a second click is dropped.
export function confirmFileDelete(state: FileEditorState): {
  request: FileDeleteRequest;
  state: FileEditorState;
} | null {
  if (state.phase !== "confirm-delete") return null;
  if (state.path === null || state.sha256 === null) return null;
  const requestId = state.requestId + 1;
  const request: FileDeleteRequest = {
    requestId,
    seq: state.seq,
    path: state.path,
    sha256: state.sha256,
  };
  return {
    request,
    state: { ...state, phase: "deleting", error: null, requestId },
  };
}

export function isFileDeleteCurrent(
  state: FileEditorState,
  request: FileDeleteRequest,
): boolean {
  return (
    state.phase === "deleting" &&
    state.seq === request.seq &&
    state.requestId === request.requestId
  );
}

/// The newest delete landed: the preview closes, and any stale reply for the
/// previous preview no longer matches the bumped sequence.
export function fileDeleteDone(
  state: FileEditorState,
  request: FileDeleteRequest,
): FileEditorState {
  if (!isFileDeleteCurrent(state, request)) return state;
  return {
    ...INITIAL_FILE_EDITOR,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

/// The newest delete failed: the preview stays open with the plain error.
export function fileDeleteFailed(
  state: FileEditorState,
  request: FileDeleteRequest,
  error: string,
): FileEditorState {
  if (!isFileDeleteCurrent(state, request)) return state;
  return { ...state, phase: "delete-error", error };
}

export type FileEditorView = {
  /// The open preview has a revision and can be rewritten as text.
  editable: boolean;
  /// The open preview has a revision and can be deleted.
  deletable: boolean;
  /// The textarea is showing (editing, saving, or a failed save).
  editing: boolean;
  saving: boolean;
  saveError: boolean;
  confirmingDelete: boolean;
  deleting: boolean;
  deleteError: boolean;
  busy: boolean;
  draft: string;
  error: string | null;
};

export function fileEditorView(state: FileEditorState): FileEditorView {
  const editing =
    state.phase === "editing" ||
    state.phase === "saving" ||
    state.phase === "save-error";
  const deleting = state.phase === "deleting";
  return {
    editable: fileEditorEditable(state),
    deletable: fileEditorDeletable(state),
    editing,
    saving: state.phase === "saving",
    saveError: state.phase === "save-error",
    confirmingDelete: state.phase === "confirm-delete",
    deleting,
    deleteError: state.phase === "delete-error",
    busy: state.phase === "saving" || deleting,
    draft: state.draft,
    error: state.error,
  };
}

export type FileCreatePhase = "closed" | "editing" | "creating" | "error";

export type FileCreateState = {
  phase: FileCreatePhase;
  /// Path typed into the New file form.
  path: string;
  error: string | null;
  /// Id of the newest create request; older replies are dropped.
  requestId: number;
  /// Bumped on every open and close; replies for another form are dropped.
  seq: number;
};

export type FileCreateRequest = {
  requestId: number;
  seq: number;
  path: string;
};

export type FileCreateBegin = {
  request: FileCreateRequest;
  state: FileCreateState;
};

export const INITIAL_FILE_CREATE: FileCreateState = {
  phase: "closed",
  path: "",
  error: null,
  requestId: 0,
  seq: 0,
};

export function openFileCreate(state: FileCreateState): FileCreateState {
  if (state.phase === "creating") return state;
  return {
    phase: "editing",
    path: "",
    error: null,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

export function updateFileCreatePath(
  state: FileCreateState,
  path: string,
): FileCreateState {
  if (state.phase !== "editing" && state.phase !== "error") return state;
  return { ...state, phase: "editing", path, error: null };
}

/// Starts one create request; a second click while creating is dropped and an
/// empty path is refused before any request is sent.
export function beginFileCreate(state: FileCreateState): FileCreateBegin | null {
  if (state.phase !== "editing" && state.phase !== "error") return null;
  const path = state.path.trim();
  if (!path) return null;
  const requestId = state.requestId + 1;
  const request: FileCreateRequest = { requestId, seq: state.seq, path };
  return {
    request,
    state: { ...state, phase: "creating", error: null, requestId },
  };
}

export function isFileCreateCurrent(
  state: FileCreateState,
  request: FileCreateRequest,
): boolean {
  return (
    state.phase === "creating" &&
    state.seq === request.seq &&
    state.requestId === request.requestId
  );
}

export function fileCreateDone(
  state: FileCreateState,
  request: FileCreateRequest,
): FileCreateState {
  if (!isFileCreateCurrent(state, request)) return state;
  return {
    ...INITIAL_FILE_CREATE,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

/// The newest create failed: the form stays open with the typed path and the
/// plain error.
export function fileCreateFailed(
  state: FileCreateState,
  request: FileCreateRequest,
  error: string,
): FileCreateState {
  if (!isFileCreateCurrent(state, request)) return state;
  return { ...state, phase: "error", error };
}

/// Closes the New file form; ignored while a create request is in flight so a
/// double click cannot close a request that is still running.
export function closeFileCreate(state: FileCreateState): FileCreateState {
  if (state.phase === "closed" || state.phase === "creating") return state;
  return {
    ...INITIAL_FILE_CREATE,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

/// Closes the form and drops any in-flight create reply, including one started
/// before the project switched.
export function resetFileCreate(state: FileCreateState): FileCreateState {
  if (state.phase === "closed") return state;
  return {
    ...INITIAL_FILE_CREATE,
    requestId: state.requestId,
    seq: state.seq + 1,
  };
}

export type FileCreateView = {
  open: boolean;
  creating: boolean;
  path: string;
  error: string | null;
};

export function fileCreateView(state: FileCreateState): FileCreateView {
  return {
    open: state.phase !== "closed",
    creating: state.phase === "creating",
    path: state.path,
    error: state.phase === "error" ? state.error : null,
  };
}
