/// One explicit lifecycle for the Settings helper update row. A manual
/// Update helper click and the boot auto-apply share one `update-apply` run:
/// a repeat click while it is in flight is dropped, only the newest request
/// id can paint the notice or the error, and a failure keeps the row open
/// with the plain error and an idle Update helper button for one retry.

export type UpdatePhase = "idle" | "applying" | "applied" | "error";

export type UpdateActionState = {
  phase: UpdatePhase;
  /// Monotonic id for the newest update-apply run; every await checks it.
  requestId: number;
  /// Applied message or plain error shown in the row, else null.
  notice: string | null;
  /// Plain error while phase is error.
  error: string | null;
};

export const INITIAL_UPDATE_ACTION: UpdateActionState = {
  phase: "idle",
  requestId: 0,
  notice: null,
  error: null,
};

export type UpdateView = {
  /// An update-apply request is in flight; the button shows a spinner.
  busy: boolean;
  /// Applied message or plain error for the row, else null.
  notice: string | null;
  /// Plain error while the last apply failed.
  error: string | null;
};

export function updateView(state: UpdateActionState): UpdateView {
  return {
    busy: state.phase === "applying",
    notice: state.notice,
    error: state.error,
  };
}

export type UpdateBegin = {
  started: boolean;
  requestId: number | null;
  state: UpdateActionState;
};

/// Starts one update-apply run from idle, applied, or error. A repeat click
/// while applying is dropped, and a retry clears the previous error. The boot
/// auto-apply passes the request id it saw when the check arrived
/// (`expectedRequestId`) so a manual apply that started or finished in between
/// suppresses it instead of starting a second run.
export function beginUpdateApply(
  state: UpdateActionState,
  expectedRequestId?: number,
): UpdateBegin {
  if (state.phase === "applying") {
    return { started: false, requestId: null, state };
  }
  if (expectedRequestId !== undefined && state.requestId !== expectedRequestId) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: "applying",
      requestId,
      notice: null,
      error: null,
    },
  };
}

/// True while `requestId` is the run on screen. A reply for an earlier run is
/// dropped.
export function isUpdateCurrent(
  state: UpdateActionState,
  requestId: number,
): boolean {
  return state.phase === "applying" && state.requestId === requestId;
}

/// The host applied the update, so the row shows the applied message.
export function updateApplyDone(
  state: UpdateActionState,
  requestId: number,
  message: string,
): UpdateActionState {
  if (!isUpdateCurrent(state, requestId)) return state;
  return {
    phase: "applied",
    requestId: state.requestId,
    notice: message,
    error: null,
  };
}

/// The apply failed, so the row stays open on the same update with the plain
/// error and an idle Update helper button for one retry.
export function updateApplyFailed(
  state: UpdateActionState,
  requestId: number,
  message: string,
): UpdateActionState {
  if (!isUpdateCurrent(state, requestId)) return state;
  return {
    phase: "error",
    requestId: state.requestId,
    notice: message,
    error: message,
  };
}
