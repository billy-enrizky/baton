import type { BranchRow } from "./branchModel";

/// One explicit lifecycle for the composer branch picker switch
/// (`git-switch-branch`). The picker is one surface: at most one switch is in
/// flight, a repeat select while one runs is dropped, only the newest request
/// id settles it, a failed switch ends its spinner and keeps the exact payload
/// for Try again, starting a switch clears the previous failure, and a thread
/// or cwd change resets the surface while keeping the request id counter
/// monotonic so a late reply never matches a fresh switch or lands in the new
/// thread.

export type BranchSwitchPayload = {
  branch: string;
  create: boolean;
  startPoint: string | null;
};

export type BranchSwitchState = {
  /// Monotonic id for the newest request, kept across resets.
  seq: number;
  /// In-flight switch, or null when the picker is idle.
  pending: { requestId: number; payload: BranchSwitchPayload } | null;
  /// Newest failure for the picker, with the payload Try again replays.
  failure: { message: string; payload: BranchSwitchPayload } | null;
};

export const INITIAL_BRANCH_SWITCH: BranchSwitchState = {
  seq: 0,
  pending: null,
  failure: null,
};

/// Maps a branch picker row to the exact `git-switch-branch` payload. The
/// current local row only closes the picker, so it has no payload.
export function branchSwitchPayload(row: BranchRow): BranchSwitchPayload | null {
  if (row.kind === "local") {
    if (row.current) return null;
    return { branch: row.name, create: false, startPoint: null };
  }
  if (row.kind === "remote") {
    return { branch: row.localName, create: true, startPoint: row.name };
  }
  return { branch: row.name, create: true, startPoint: null };
}

export type BranchSwitchBegin = {
  started: boolean;
  requestId: number | null;
  state: BranchSwitchState;
};

/// Starts one switch. A select while a switch is already in flight is dropped;
/// a fresh switch clears the previous failure.
export function beginBranchSwitch(
  state: BranchSwitchState,
  payload: BranchSwitchPayload,
): BranchSwitchBegin {
  if (state.pending) return { started: false, requestId: null, state };
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: { requestId, payload },
      failure: null,
    },
  };
}

/// True only while `requestId` is still the newest switch.
export function isBranchSwitchCurrent(
  state: BranchSwitchState,
  requestId: number,
): boolean {
  return state.pending?.requestId === requestId;
}

/// The newest switch landed, so its spinner clears and no failure shows.
export function branchSwitchDone(
  state: BranchSwitchState,
  requestId: number,
): BranchSwitchState {
  if (!isBranchSwitchCurrent(state, requestId)) return state;
  return { seq: state.seq, pending: null, failure: null };
}

/// The newest switch failed, so its spinner clears and the plain error shows
/// in the picker with Try again replaying the exact payload the user chose.
export function branchSwitchFailed(
  state: BranchSwitchState,
  requestId: number,
  message: string,
): BranchSwitchState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  return {
    seq: state.seq,
    pending: null,
    failure: { message, payload: pending.payload },
  };
}

/// Reopening the picker clears the previous switch failure only; a switch in
/// flight and the request id counter are untouched.
export function clearBranchSwitchFailure(
  state: BranchSwitchState,
): BranchSwitchState {
  if (state.failure === null) return state;
  return { ...state, failure: null };
}

/// A thread or cwd change drops the picker's pending switch and failure while
/// keeping `seq` monotonic, so a late reply from the previous target cannot
/// settle a switch started for the new one.
export function resetBranchSwitch(state: BranchSwitchState): BranchSwitchState {
  if (state.pending === null && state.failure === null) return state;
  return { seq: state.seq, pending: null, failure: null };
}

export type BranchSwitchView = {
  /// A switch is in flight, so the trigger spins and the rows are blocked.
  busy: boolean;
  /// Plain failure for the picker, else null.
  error: string | null;
  /// The payload Try again replays, else null.
  retry: BranchSwitchPayload | null;
};

export function branchSwitchView(state: BranchSwitchState): BranchSwitchView {
  return {
    busy: state.pending !== null,
    error: state.failure?.message ?? null,
    retry: state.failure?.payload ?? null,
  };
}
