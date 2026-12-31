/// One explicit lifecycle for the Changes panel checkpoint diffs
/// (`checkpoint-diff`). Every checkpoint turn owns its own in-flight request,
/// loaded diff, and failure so one checkpoint never disables, replaces, or
/// speaks for another.

import type { CheckpointDiff } from "./catalog";

export function checkpointKey(turn: number): string {
  return `turn:${turn}`;
}

export type CheckpointRequest = {
  requestId: number;
  turn: number;
};

export type CheckpointFailure = {
  turn: number;
  message: string;
};

export type CheckpointDiffState = {
  /// Monotonic id for the newest checkpoint request across every turn.
  seq: number;
  /// In-flight request per checkpoint turn.
  pending: Record<string, CheckpointRequest>;
  /// Loaded diff per checkpoint turn.
  diffs: Record<string, CheckpointDiff>;
  /// Failure per checkpoint turn.
  failures: Record<string, CheckpointFailure>;
};

export const INITIAL_CHECKPOINT_DIFF: CheckpointDiffState = {
  seq: 0,
  pending: {},
  diffs: {},
  failures: {},
};

export type CheckpointDiffBegin = {
  started: boolean;
  requestId: number | null;
  state: CheckpointDiffState;
};

/// Starts one checkpoint diff request. A repeat request on a turn that is
/// already loading is dropped; another turn starts its own request without
/// clearing the first turn's spinner, loaded diff, or failure.
export function beginCheckpointDiff(
  state: CheckpointDiffState,
  turn: number,
): CheckpointDiffBegin {
  const key = checkpointKey(turn);
  if (state.pending[key]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: { ...state.pending, [key]: { requestId, turn } },
      diffs: state.diffs,
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its turn.
export function isCheckpointDiffCurrent(
  state: CheckpointDiffState,
  turn: number,
  requestId: number,
): boolean {
  return state.pending[checkpointKey(turn)]?.requestId === requestId;
}

/// The newest success reply for this turn landed, so its spinner clears and
/// its diff shows under its own row.
export function checkpointDiffDone(
  state: CheckpointDiffState,
  turn: number,
  requestId: number,
  diff: CheckpointDiff,
): CheckpointDiffState {
  if (!isCheckpointDiffCurrent(state, turn, requestId)) return state;
  const key = checkpointKey(turn);
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return {
    ...state,
    pending,
    diffs: { ...state.diffs, [key]: diff },
    failures,
  };
}

/// The newest failure for this turn landed, so its spinner clears and the
/// plain error shows on that turn only, keeping any diff already loaded.
export function checkpointDiffFailed(
  state: CheckpointDiffState,
  turn: number,
  requestId: number,
  message: string,
): CheckpointDiffState {
  if (!isCheckpointDiffCurrent(state, turn, requestId)) return state;
  const key = checkpointKey(turn);
  const pending = { ...state.pending };
  delete pending[key];
  return {
    ...state,
    pending,
    failures: { ...state.failures, [key]: { turn, message } },
  };
}

export type CheckpointDiffRow = {
  busy: boolean;
  diff: CheckpointDiff | null;
  failure: CheckpointFailure | null;
};

export function checkpointDiffRow(
  state: CheckpointDiffState,
  turn: number,
): CheckpointDiffRow {
  const key = checkpointKey(turn);
  return {
    busy: state.pending[key] !== undefined,
    diff: state.diffs[key] ?? null,
    failure: state.failures[key] ?? null,
  };
}

/// Drops transport failures once the host answers again so a timeout cannot
/// linger under a checkpoint row after the helper reconnects.
export function clearCheckpointDiffTransportErrors(
  state: CheckpointDiffState,
  isTransport: (message: string) => boolean,
): CheckpointDiffState {
  const failures = { ...state.failures };
  let changed = false;
  for (const key of Object.keys(failures)) {
    const failure = failures[key];
    if (failure && isTransport(failure.message)) {
      delete failures[key];
      changed = true;
    }
  }
  return changed ? { ...state, failures } : state;
}

/// Clears every checkpoint request when the thread changes while keeping the
/// request id counter monotonic, so a reply from the previous thread can never
/// match a fresh request that starts after the switch.
export function resetCheckpointDiff(state: CheckpointDiffState): CheckpointDiffState {
  return {
    seq: state.seq,
    pending: {},
    diffs: {},
    failures: {},
  };
}
