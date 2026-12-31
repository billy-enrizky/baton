/// One explicit lifecycle for the Skills & MCP bulk MCP actions (`mcp-sync`
/// and `mcp-restore`) and their confirmation forms. Sync and restore each own
/// at most one open form and one in-flight request: a repeat confirm on an
/// action that is already working is dropped, the other action opens its form
/// and runs independently without clearing the first action's spinner, form,
/// failure, or notice, only the newest request id for an action clears its
/// spinner or shows its result, a failure keeps that action's form open and
/// remembers the exact harnesses Try again should replay, and Cancel is
/// ignored while that action is working.

import type { McpSyncHarnessId } from "./skills";

export type McpActionKind = "sync" | "restore";

export type McpActionNotice = {
  tone: "ok" | "error";
  message: string;
};

export type McpActionFailure = {
  message: string;
  harnesses: McpSyncHarnessId[];
};

export type McpActionRequest = {
  requestId: number;
  kind: McpActionKind;
  harnesses: McpSyncHarnessId[];
};

export type McpActionState = {
  /// Monotonic id for the newest request across both actions.
  seq: number;
  /// Whether each action's confirmation form is open.
  forms: Record<McpActionKind, boolean>;
  /// In-flight request per action.
  pending: Partial<Record<McpActionKind, McpActionRequest>>;
  /// Result notice per action.
  notices: Partial<Record<McpActionKind, McpActionNotice>>;
  /// Failure per action; Try again replays its harnesses.
  failures: Partial<Record<McpActionKind, McpActionFailure>>;
};

export const INITIAL_MCP_ACTION: McpActionState = {
  seq: 0,
  forms: { sync: false, restore: false },
  pending: {},
  notices: {},
  failures: {},
};

function without<K extends string, V>(
  record: Partial<Record<K, V>>,
  key: K,
): Partial<Record<K, V>> {
  if (record[key] === undefined) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

/// Opens one action's confirmation form and clears that action's previous
/// notice and failure. An open form or a working action is left alone.
export function openMcpAction(
  state: McpActionState,
  kind: McpActionKind,
): McpActionState {
  if (state.pending[kind] || state.forms[kind]) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: true },
    notices: without(state.notices, kind),
    failures: without(state.failures, kind),
  };
}

/// Closes one action's confirmation form and clears its notice and failure.
/// Cancel is ignored while that action's request is in flight.
export function closeMcpAction(
  state: McpActionState,
  kind: McpActionKind,
): McpActionState {
  if (state.pending[kind]) return state;
  if (
    !state.forms[kind] &&
    state.notices[kind] === undefined &&
    state.failures[kind] === undefined
  ) {
    return state;
  }
  return {
    ...state,
    forms: { ...state.forms, [kind]: false },
    notices: without(state.notices, kind),
    failures: without(state.failures, kind),
  };
}

/// Clears one action's notice and failure when the user edits its harness
/// selection. The working action keeps its spinner.
export function clearMcpActionNotice(
  state: McpActionState,
  kind: McpActionKind,
): McpActionState {
  if (state.pending[kind]) return state;
  const notices = without(state.notices, kind);
  const failures = without(state.failures, kind);
  if (notices === state.notices && failures === state.failures) return state;
  return { ...state, notices, failures };
}

export type McpActionBegin = {
  started: boolean;
  requestId: number | null;
  state: McpActionState;
};

/// Starts one action for a set of harnesses. A repeat confirm on an action
/// that is already working is dropped; the other action starts its own request
/// without clearing the first action's spinner, form, failure, or notice.
export function beginMcpAction(
  state: McpActionState,
  kind: McpActionKind,
  harnesses: McpSyncHarnessId[],
): McpActionBegin {
  if (state.pending[kind]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      ...state,
      seq: requestId,
      pending: {
        ...state.pending,
        [kind]: { requestId, kind, harnesses: [...harnesses] },
      },
      notices: without(state.notices, kind),
      failures: without(state.failures, kind),
    },
  };
}

/// True only while `requestId` is still the newest request for its action.
export function isMcpActionCurrent(
  state: McpActionState,
  kind: McpActionKind,
  requestId: number,
): boolean {
  return state.pending[kind]?.requestId === requestId;
}

/// The newest success reply for an action settled it: its spinner clears, its
/// confirmation form closes, and its notice shows.
export function mcpActionDone(
  state: McpActionState,
  kind: McpActionKind,
  requestId: number,
  notice: McpActionNotice,
): McpActionState {
  if (!isMcpActionCurrent(state, kind, requestId)) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: false },
    pending: without(state.pending, kind),
    notices: { ...state.notices, [kind]: notice },
    failures: without(state.failures, kind),
  };
}

/// The newest failure for an action settled it: its spinner clears, its
/// confirmation form stays open, and its plain error and Try again harnesses
/// are kept for that action only.
export function mcpActionFailed(
  state: McpActionState,
  kind: McpActionKind,
  requestId: number,
  message: string,
  harnesses: McpSyncHarnessId[],
): McpActionState {
  if (!isMcpActionCurrent(state, kind, requestId)) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: true },
    pending: without(state.pending, kind),
    notices: without(state.notices, kind),
    failures: {
      ...state.failures,
      [kind]: { message, harnesses: [...harnesses] },
    },
  };
}

export type McpActionView = {
  formOpen: boolean;
  busy: boolean;
  notice: McpActionNotice | null;
  failure: McpActionFailure | null;
};

export function mcpActionView(
  state: McpActionState,
  kind: McpActionKind,
): McpActionView {
  return {
    formOpen: state.forms[kind],
    busy: state.pending[kind] !== undefined,
    notice: state.notices[kind] ?? null,
    failure: state.failures[kind] ?? null,
  };
}
