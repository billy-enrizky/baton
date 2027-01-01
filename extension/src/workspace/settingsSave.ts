/// One explicit lifecycle for the Settings page saves. Git settings are keyed
/// by repository cwd and own a load and a save; the Current project and Agent
/// launch defaults forms own one keyed save each. Every surface has at most
/// one request in flight, only the newest request id settles it, a reply that
/// lands for another cwd or after an edit never paints, a failed save keeps
/// the exact payload Try again replays, and a cwd or project change resets the
/// surface while keeping `seq` monotonic so a late reply cannot settle a fresh
/// request.

export type GitSettingsValues = {
  name: string;
  email: string;
  default_branch: string;
};

export type GitSettingsPhase =
  | "idle"
  | "loading"
  | "ready"
  | "saving"
  | "unavailable"
  | "failed";

export type GitSettingsFailure =
  | { channel: "load"; message: string }
  | { channel: "save"; message: string; payload: GitSettingsValues };

export type GitSettingsRequest = {
  requestId: number;
  channel: "load" | "save";
  cwd: string;
  payload: GitSettingsValues | null;
};

export type GitSettingsState = {
  /// Monotonic request id across every load, save, and reset.
  seq: number;
  /// The cwd this state describes; "" when nothing is loaded.
  cwd: string;
  phase: GitSettingsPhase;
  pending: GitSettingsRequest | null;
  failure: GitSettingsFailure | null;
  /// Saved notice for `cwd`; cleared by an edit or a new request.
  saved: boolean;
};

export const INITIAL_GIT_SETTINGS: GitSettingsState = {
  seq: 0,
  cwd: "",
  phase: "idle",
  pending: null,
  failure: null,
  saved: false,
};

export type GitSettingsBegin = {
  requestId: number;
  state: GitSettingsState;
} | null;

export type GitSettingsSaveRetry = {
  requestId: number;
  payload: GitSettingsValues;
  state: GitSettingsState;
} | null;

/// True when a git-settings error is the host saying the cwd is not a git
/// repository. Every other error is a failure the form can retry.
export function isGitNotRepositoryError(message: string): boolean {
  return /not a git repository/i.test(message);
}

/// Starts one load for `cwd`. The cwd effect asks on every switch; a repeat
/// ask for the cwd the state already describes is dropped, and any request in
/// flight for another cwd is superseded so its reply goes stale.
export function beginGitLoad(
  state: GitSettingsState,
  cwd: string,
): GitSettingsBegin {
  const key = cwd.trim();
  if (!key) return null;
  if (state.cwd === key && state.phase !== "idle") return null;
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      seq: requestId,
      cwd: key,
      phase: "loading",
      pending: { requestId, channel: "load", cwd: key, payload: null },
      failure: null,
      saved: false,
    },
  };
}

/// Try again after a failed load for the cwd on screen.
export function retryGitLoad(state: GitSettingsState): GitSettingsBegin {
  if (state.phase !== "failed" || state.failure?.channel !== "load") return null;
  if (state.cwd === "") return null;
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      seq: requestId,
      phase: "loading",
      pending: { requestId, channel: "load", cwd: state.cwd, payload: null },
      failure: null,
      saved: false,
    },
  };
}

/// True only while `requestId` is still the newest git request.
export function isGitRequestCurrent(
  state: GitSettingsState,
  requestId: number,
): boolean {
  return state.pending?.requestId === requestId;
}

/// The newest load landed: the form becomes editable and no failure shows.
export function gitLoadDone(
  state: GitSettingsState,
  requestId: number,
): GitSettingsState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  if (pending.channel !== "load") return state;
  return { ...state, phase: "ready", pending: null, failure: null, saved: false };
}

/// The newest load answered that the cwd is not a git repository.
export function gitLoadUnavailable(
  state: GitSettingsState,
  requestId: number,
): GitSettingsState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  if (pending.channel !== "load") return state;
  return {
    ...state,
    phase: "unavailable",
    pending: null,
    failure: null,
    saved: false,
  };
}

/// The newest load failed for a reason the form can retry.
export function gitLoadFailed(
  state: GitSettingsState,
  requestId: number,
  message: string,
): GitSettingsState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  if (pending.channel !== "load") return state;
  return {
    ...state,
    phase: "failed",
    pending: null,
    failure: { channel: "load", message },
    saved: false,
  };
}

/// Starts one save for the cwd on screen with the exact payload Try again
/// replays. A save while the form is not ready (loading, saving, failed,
/// unavailable) or for another cwd is dropped.
export function beginGitSave(
  state: GitSettingsState,
  cwd: string,
  payload: GitSettingsValues,
): GitSettingsBegin {
  const key = cwd.trim();
  if (!key || state.cwd !== key || state.phase !== "ready") return null;
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      seq: requestId,
      cwd: key,
      phase: "saving",
      pending: { requestId, channel: "save", cwd: key, payload },
      failure: null,
      saved: false,
    },
  };
}

/// Try again after a failed save, replaying the payload that failed.
export function retryGitSave(state: GitSettingsState): GitSettingsSaveRetry {
  if (state.phase !== "ready" || state.failure?.channel !== "save") return null;
  const payload = state.failure.payload;
  const next = beginGitSave(state, state.cwd, payload);
  if (next === null) return null;
  return { requestId: next.requestId, payload, state: next.state };
}

/// The newest save landed: the form is editable again and shows its notice.
export function gitSaveDone(
  state: GitSettingsState,
  requestId: number,
): GitSettingsState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  if (pending.channel !== "save") return state;
  return { ...state, phase: "ready", pending: null, failure: null, saved: true };
}

/// The newest save failed: the form keeps its draft and shows the plain error
/// with Try again replaying the exact payload that failed.
export function gitSaveFailed(
  state: GitSettingsState,
  requestId: number,
  message: string,
): GitSettingsState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  if (pending.channel !== "save" || pending.payload === null) return state;
  return {
    ...state,
    phase: "ready",
    pending: null,
    failure: { channel: "save", message, payload: pending.payload },
    saved: false,
  };
}

/// Editing a field clears the saved notice and the previous save failure so
/// Try again never replays an old payload.
export function editGitSettings(state: GitSettingsState): GitSettingsState {
  if (state.failure?.channel === "load") return state;
  if (!state.saved && state.failure === null) return state;
  return { ...state, saved: false, failure: null };
}

/// No cwd on screen returns the surface to idle while keeping `seq` monotonic
/// so a late reply can never settle the next cwd's request.
export function resetGitSettings(state: GitSettingsState): GitSettingsState {
  if (
    state.cwd === "" &&
    state.phase === "idle" &&
    state.pending === null &&
    state.failure === null &&
    !state.saved
  ) {
    return state;
  }
  return {
    seq: state.seq,
    cwd: "",
    phase: "idle",
    pending: null,
    failure: null,
    saved: false,
  };
}

export type GitSettingsView = {
  phase: GitSettingsPhase;
  busy: boolean;
  saving: boolean;
  editable: boolean;
  saved: boolean;
  error: string | null;
  retry: "load" | "save" | null;
};

/// The view for the cwd on screen. State that belongs to another cwd reads as
/// loading until its load starts, so the previous repository's form is never
/// shown, edited, or saved under the new cwd.
export function gitSettingsView(
  state: GitSettingsState,
  cwd: string,
): GitSettingsView {
  const key = cwd.trim();
  const idle: GitSettingsView = {
    phase: "idle",
    busy: false,
    saving: false,
    editable: false,
    saved: false,
    error: null,
    retry: null,
  };
  if (!key) return idle;
  if (state.cwd !== key) {
    return {
      phase: "loading",
      busy: true,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    };
  }
  if (state.phase === "loading") {
    return {
      phase: "loading",
      busy: true,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    };
  }
  if (state.phase === "saving") {
    return {
      phase: "saving",
      busy: true,
      saving: true,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    };
  }
  if (state.phase === "unavailable") {
    return {
      phase: "unavailable",
      busy: false,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    };
  }
  if (state.phase === "failed") {
    const error =
      state.failure?.channel === "load" ? state.failure.message : null;
    return {
      phase: "failed",
      busy: false,
      saving: false,
      editable: false,
      saved: false,
      error,
      retry: error === null ? null : "load",
    };
  }
  if (state.phase === "ready") {
    const error =
      state.failure?.channel === "save" ? state.failure.message : null;
    return {
      phase: "ready",
      busy: false,
      saving: false,
      editable: true,
      saved: state.saved,
      error,
      retry: error === null ? null : "save",
    };
  }
  return idle;
}

export type FormSaveState<T> = {
  seq: number;
  pending: { requestId: number; key: string; payload: T } | null;
  savedKey: string;
  failure: { key: string; message: string; payload: T } | null;
};

export function initialFormSave<T>(): FormSaveState<T> {
  return { seq: 0, pending: null, savedKey: "", failure: null };
}

export type FormSaveBegin<T> = {
  requestId: number;
  state: FormSaveState<T>;
} | null;

/// Starts one save for `key` with the payload Try again replays. One save
/// runs at a time across the form, so a repeat click while a save is in
/// flight is dropped and the request id counter stays monotonic.
export function beginFormSave<T>(
  state: FormSaveState<T>,
  key: string,
  payload: T,
): FormSaveBegin<T> {
  const clean = key.trim();
  if (!clean || state.pending !== null) return null;
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      seq: requestId,
      pending: { requestId, key: clean, payload },
      savedKey: "",
      failure: null,
    },
  };
}

export function isFormSaveCurrent<T>(
  state: FormSaveState<T>,
  requestId: number,
): boolean {
  return state.pending?.requestId === requestId;
}

/// The newest save landed: its notice shows for the key that saved, never for
/// another key the user has since switched to.
export function formSaveDone<T>(
  state: FormSaveState<T>,
  requestId: number,
): FormSaveState<T> {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  return { seq: state.seq, pending: null, savedKey: pending.key, failure: null };
}

/// The newest save failed: the plain error and the replay payload belong to
/// the key that failed.
export function formSaveFailed<T>(
  state: FormSaveState<T>,
  requestId: number,
  message: string,
): FormSaveState<T> {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  return {
    seq: state.seq,
    pending: null,
    savedKey: "",
    failure: { key: pending.key, message, payload: pending.payload },
  };
}

/// Try again after a failed save for `key`, replaying the exact payload.
export function retryFormSave<T>(
  state: FormSaveState<T>,
  key: string,
): FormSaveBegin<T> {
  const failure = state.failure;
  const clean = key.trim();
  if (failure === null || clean === "" || failure.key !== clean) return null;
  return beginFormSave(state, failure.key, failure.payload);
}

/// Editing a field clears this key's saved notice and previous failure.
export function editFormSave<T>(
  state: FormSaveState<T>,
  key: string,
): FormSaveState<T> {
  const clean = key.trim();
  if (clean === "") return state;
  const savedKey = state.savedKey === clean ? "" : state.savedKey;
  const failure = state.failure?.key === clean ? null : state.failure;
  if (savedKey === state.savedKey && failure === state.failure) return state;
  return { ...state, savedKey, failure };
}

/// Switching project clears the saved notice and any previous failure while
/// keeping the in-flight save and `seq` so its reply can never settle another
/// key's form.
export function resetFormSave<T>(state: FormSaveState<T>): FormSaveState<T> {
  if (state.savedKey === "" && state.failure === null) return state;
  return { ...state, savedKey: "", failure: null };
}

export type FormSaveView<T> = {
  busy: boolean;
  saved: boolean;
  error: string | null;
  retry: T | null;
};

/// The view for `key`: the spinner is global to the single in-flight save,
/// while the saved notice, error, and replay payload only show for the key
/// they belong to.
export function formSaveView<T>(
  state: FormSaveState<T>,
  key: string,
): FormSaveView<T> {
  const clean = key.trim();
  const failure =
    clean !== "" && state.failure?.key === clean ? state.failure : null;
  return {
    busy: state.pending !== null,
    saved: clean !== "" && state.savedKey === clean,
    error: failure === null ? null : failure.message,
    retry: failure === null ? null : failure.payload,
  };
}
