/// One explicit lifecycle for the three ways out of the project chooser:
/// Open project (project-create), Start without a folder (project-scratch),
/// and Select folder (project-pick-folder plus its status polling). All three
/// own the next active project, so only one may run at a time: a click on any
/// chooser control while an action is in flight is dropped, every action
/// carries a monotonic id, and a reply or poll for an older id never changes
/// the folder, opens the workspace, or paints an error. A failure keeps the
/// chooser on the same input with the plain error and idle controls for one
/// retry, and leaving the chooser advances the id so a late reply paints
/// nothing.

export type ChooserActionKind = "open" | "scratch" | "pick";

export type ChooserActionPhase = "idle" | "running" | "error";

export type ChooserActionState = {
  phase: ChooserActionPhase;
  /// The action in flight, or the one that failed; null while idle.
  action: ChooserActionKind | null;
  /// Monotonic id for the newest chooser action; every await checks it.
  requestId: number;
  /// Raw error detail for the failed action, else null.
  detail: string | null;
};

export const INITIAL_CHOOSER_ACTION: ChooserActionState = {
  phase: "idle",
  action: null,
  requestId: 0,
  detail: null,
};

export type ChooserActionView = {
  /// One action is in flight: every chooser control stays disabled so only
  /// the running transition can change the project.
  busy: boolean;
  /// The action in flight, so its own button shows the spinner, else null.
  running: ChooserActionKind | null;
  /// Raw error detail for the failed action, else null.
  error: string | null;
  /// True while the Select folder picker is out.
  picking: boolean;
};

export function chooserActionView(state: ChooserActionState): ChooserActionView {
  const running = state.phase === "running" ? state.action : null;
  return {
    busy: state.phase === "running",
    running,
    error: state.phase === "error" ? state.detail : null,
    picking: running === "pick",
  };
}

export type ChooserActionBegin = {
  started: boolean;
  requestId: number | null;
  state: ChooserActionState;
};

/// Starts one chooser action from idle or error. A click while any chooser
/// action is in flight is dropped, and a new action clears the previous
/// error.
export function beginChooserAction(
  state: ChooserActionState,
  action: ChooserActionKind,
): ChooserActionBegin {
  if (state.phase === "running") {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: { phase: "running", action, requestId, detail: null },
  };
}

/// True while `requestId` is the chooser action on screen. A reply or poll
/// for an earlier action is dropped.
export function isChooserActionCurrent(
  state: ChooserActionState,
  requestId: number,
): boolean {
  return state.phase === "running" && state.requestId === requestId;
}

/// The newest action finished, so the chooser closes on the chosen project.
/// The monotonic id is kept so a stale reply can never match the next action.
export function chooserActionDone(
  state: ChooserActionState,
  requestId: number,
): ChooserActionState {
  if (!isChooserActionCurrent(state, requestId)) return state;
  return {
    phase: "idle",
    action: null,
    requestId: state.requestId,
    detail: null,
  };
}

/// The newest action failed without a transport error, so the chooser stays
/// on the same input with the plain error and idle controls for one retry.
export function chooserActionFailed(
  state: ChooserActionState,
  requestId: number,
  detail: string,
): ChooserActionState {
  if (!isChooserActionCurrent(state, requestId)) return state;
  return {
    phase: "error",
    action: state.action,
    requestId: state.requestId,
    detail,
  };
}

/// Editing the folder or picking a recent project clears the failed action so
/// the controls are idle again and the new input can be checked.
export function clearChooserActionError(
  state: ChooserActionState,
): ChooserActionState {
  if (state.phase !== "error") return state;
  return {
    phase: "idle",
    action: null,
    requestId: state.requestId,
    detail: null,
  };
}

/// Leaving the chooser invalidates any action still in flight (including a
/// folder picker polling loop) and drops its error.
export function resetChooserAction(
  state: ChooserActionState,
): ChooserActionState {
  if (state.phase === "idle") return state;
  return {
    phase: "idle",
    action: null,
    requestId: state.requestId + 1,
    detail: null,
  };
}
