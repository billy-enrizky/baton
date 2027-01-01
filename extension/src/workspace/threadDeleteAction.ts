import type { ThreadSummary } from "./catalog";

/// One explicit lifecycle for the Thread delete dialog. The dialog is a single
/// modal with one target: while a delete is stopping the turn or deleting,
/// Cancel, Escape, the backdrop, and opening another target are ignored, a
/// repeat confirm is dropped, and only the newest confirm run can advance the
/// dialog, close it, or show its error.

export type ThreadDeletePhase =
  | "closed"
  | "confirm"
  | "stopping"
  | "deleting"
  | "error";

export type ThreadDeleteState = {
  phase: ThreadDeletePhase;
  /// Thread the dialog confirms; null while closed.
  target: ThreadSummary | null;
  /// Monotonic id for the newest confirm run; every await checks it.
  requestId: number;
  /// Plain error shown while phase is error.
  error: string | null;
};

export const INITIAL_THREAD_DELETE: ThreadDeleteState = {
  phase: "closed",
  target: null,
  requestId: 0,
  error: null,
};

export type ThreadDeleteView = {
  /// The dialog is open.
  open: boolean;
  /// Confirm is working: stopping the turn or deleting.
  busy: "stopping" | "deleting" | null;
  /// Plain error for the dialog, else null.
  error: string | null;
};

export function isThreadDeleteBusy(state: ThreadDeleteState): boolean {
  return state.phase === "stopping" || state.phase === "deleting";
}

/// Opens the dialog for one thread and clears any earlier error. Ignored
/// while a delete is in flight so a late reply for that run cannot close or
/// rewrite the newly opened dialog.
export function openThreadDelete(
  state: ThreadDeleteState,
  target: ThreadSummary,
): ThreadDeleteState {
  if (isThreadDeleteBusy(state)) return state;
  return { ...state, phase: "confirm", target, error: null };
}

/// Cancel, Escape, or the backdrop. Ignored while a delete is in flight, and
/// when the dialog is already closed.
export function cancelThreadDelete(state: ThreadDeleteState): ThreadDeleteState {
  if (state.phase === "closed" || isThreadDeleteBusy(state)) return state;
  return { ...state, phase: "closed", target: null, error: null };
}

export type ThreadDeleteBegin = {
  started: boolean;
  requestId: number | null;
  state: ThreadDeleteState;
};

/// Confirms the delete. A repeat confirm while the run is in flight is
/// dropped; a retry from the error phase advances the request id and clears
/// the error. `running` decides whether the turn stops before the delete.
export function beginThreadDelete(
  state: ThreadDeleteState,
  running: boolean,
): ThreadDeleteBegin {
  if (state.phase !== "confirm" && state.phase !== "error") {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: running ? "stopping" : "deleting",
      target: state.target,
      requestId,
      error: null,
    },
  };
}

/// True while `requestId` is still the confirm run on screen: stopping the
/// turn or deleting. A reply for an earlier run is dropped.
export function isThreadDeleteCurrent(
  state: ThreadDeleteState,
  requestId: number,
): boolean {
  return isThreadDeleteBusy(state) && state.requestId === requestId;
}

/// The turn settled, so the same run moves on to the delete request.
export function threadDeleteStoppingDone(
  state: ThreadDeleteState,
  requestId: number,
): ThreadDeleteState {
  if (!isThreadDeleteCurrent(state, requestId) || state.phase !== "stopping") {
    return state;
  }
  return { ...state, phase: "deleting" };
}

/// The thread is already gone (settle wait or delete reply), so the dialog
/// closes the same way a successful delete closes it.
export function threadDeleteGone(
  state: ThreadDeleteState,
  requestId: number,
): ThreadDeleteState {
  if (!isThreadDeleteCurrent(state, requestId)) return state;
  return { ...state, phase: "closed", target: null, error: null };
}

/// The host deleted the thread, so the dialog closes.
export function threadDeleteDone(
  state: ThreadDeleteState,
  requestId: number,
): ThreadDeleteState {
  if (!isThreadDeleteCurrent(state, requestId)) return state;
  return { ...state, phase: "closed", target: null, error: null };
}

/// The run failed (stop timeout, transport error, or a refused delete). The
/// dialog stays open on the same target with the plain error and an idle
/// confirm so the user can retry.
export function threadDeleteFailed(
  state: ThreadDeleteState,
  requestId: number,
  message: string,
): ThreadDeleteState {
  if (!isThreadDeleteCurrent(state, requestId)) return state;
  return { ...state, phase: "error", error: message };
}

export function threadDeleteView(state: ThreadDeleteState): ThreadDeleteView {
  return {
    open: state.phase !== "closed",
    busy:
      state.phase === "stopping"
        ? "stopping"
        : state.phase === "deleting"
          ? "deleting"
          : null,
    error: state.error,
  };
}
