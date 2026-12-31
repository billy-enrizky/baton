/// One explicit lifecycle for the workspace quick command runs
/// (`pty-write`). Every saved command owns its own in-flight request and
/// failure so one command never disables, clears, or speaks for another.

export function quickCommandKey(id: string): string {
  return `cmd:${id}`;
}

export type QuickCommandRequest = {
  requestId: number;
  id: string;
  command: string;
};

export type QuickCommandFailure = {
  id: string;
  command: string;
  message: string;
};

export type QuickCommandState = {
  /// Monotonic id for the newest quick command run across every command.
  seq: number;
  /// In-flight run per saved command.
  pending: Record<string, QuickCommandRequest>;
  /// Failure per saved command.
  failures: Record<string, QuickCommandFailure>;
};

export const INITIAL_QUICK_COMMAND: QuickCommandState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type QuickCommandBegin = {
  started: boolean;
  requestId: number | null;
  state: QuickCommandState;
};

/// Starts one quick command run. A repeat click on a command that is already
/// running is dropped; another command runs without clearing the first
/// command's spinner or failure.
export function beginQuickCommand(
  state: QuickCommandState,
  id: string,
  command: string,
): QuickCommandBegin {
  const key = quickCommandKey(id);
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
      pending: { ...state.pending, [key]: { requestId, id, command } },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest run for its command.
export function isQuickCommandCurrent(
  state: QuickCommandState,
  id: string,
  requestId: number,
): boolean {
  return state.pending[quickCommandKey(id)]?.requestId === requestId;
}

/// The newest run for this command was accepted by the terminal, so its
/// spinner and any previous failure clear.
export function quickCommandDone(
  state: QuickCommandState,
  id: string,
  requestId: number,
): QuickCommandState {
  if (!isQuickCommandCurrent(state, id, requestId)) return state;
  const key = quickCommandKey(id);
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest run for this command failed, so its spinner clears and the
/// plain error shows on that command only, remembering the exact command.
export function quickCommandFailed(
  state: QuickCommandState,
  id: string,
  requestId: number,
  command: string,
  message: string,
): QuickCommandState {
  if (!isQuickCommandCurrent(state, id, requestId)) return state;
  const key = quickCommandKey(id);
  const pending = { ...state.pending };
  delete pending[key];
  return {
    ...state,
    pending,
    failures: { ...state.failures, [key]: { id, command, message } },
  };
}

export type QuickCommandRow = {
  busy: boolean;
  failure: QuickCommandFailure | null;
};

export function quickCommandRow(state: QuickCommandState, id: string): QuickCommandRow {
  const key = quickCommandKey(id);
  return {
    busy: state.pending[key] !== undefined,
    failure: state.failures[key] ?? null,
  };
}
