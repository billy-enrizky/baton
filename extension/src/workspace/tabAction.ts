/// One explicit lifecycle for every Browser tabs action: the page controls
/// (new tab, read active page, read tabs, open URL, search web, undo, enable
/// full undo, close origin, close selected, revoke a grant, enable groups,
/// group selected), every per-tab row action (focus, read, allow and read,
/// pin, mute, reload, duplicate, move, move to window, move to group, ungroup,
/// discard, group, rename, allow and rename, navigate, close), every group
/// action (update, ungroup, close), the activity strip Switch, and opening a
/// link from a message.
///
/// Every control owns a key: at most one request is in flight per key, a
/// repeat click on a working key is dropped, another key keeps its own spinner
/// and failure, only the newest request id for a key settles it, and a failure
/// keeps the exact payload Try again replays (the same tab, name, URL, origin,
/// or action id, so a retry repeats what failed instead of whatever the form
/// shows now).

import type { TabGroupColor, TabGroupInfo, TabInfo } from "./browser";

export type TabRowActionPayload =
  | { kind: "focus"; tab: TabInfo }
  | { kind: "read"; tab: TabInfo }
  | { kind: "allow-read"; tab: TabInfo }
  | { kind: "pin"; tab: TabInfo; pinned: boolean }
  | { kind: "mute"; tab: TabInfo; muted: boolean }
  | { kind: "reload"; tab: TabInfo }
  | { kind: "duplicate"; tab: TabInfo }
  | { kind: "move"; tab: TabInfo }
  | { kind: "discard"; tab: TabInfo }
  | { kind: "group"; tab: TabInfo }
  | { kind: "rename"; tab: TabInfo; name: string }
  | { kind: "grant-rename"; tab: TabInfo; name: string }
  | { kind: "navigate"; tab: TabInfo; url: string }
  | { kind: "close"; tab: TabInfo }
  | { kind: "move-to-window"; tab: TabInfo; windowId: number }
  | { kind: "move-to-group"; tab: TabInfo; group: TabGroupInfo }
  | { kind: "ungroup-tab"; tab: TabInfo; group: TabGroupInfo | null };

export type TabActionPayload =
  | { kind: "new-tab" }
  | { kind: "read-active" }
  | { kind: "read-tabs" }
  | { kind: "open-url"; url: string }
  | { kind: "search-web"; query: string }
  | { kind: "undo"; actionId: string }
  | { kind: "enable-sessions" }
  | { kind: "close-origin"; origin: string }
  | { kind: "close-selected"; tabs: TabInfo[] }
  | { kind: "revoke"; origin: string }
  | { kind: "message-open-url"; messageId: number; url: string }
  | {
      kind: "switch-activity";
      tabId: number;
      windowId: number;
      title: string;
      url: string;
    }
  | TabRowActionPayload
  | { kind: "enable-groups" }
  | { kind: "group-selected"; tabs: TabInfo[]; name: string; color: TabGroupColor }
  | {
      kind: "update-group";
      group: TabGroupInfo;
      changes: { title?: string; color?: TabGroupColor; collapsed?: boolean };
    }
  | { kind: "ungroup-group"; group: TabGroupInfo; tabs: TabInfo[] }
  | { kind: "close-group"; group: TabGroupInfo; tabs: TabInfo[] };

export type TabActionPayloadKind = TabActionPayload["kind"];

const ROW_ACTIONS: ReadonlySet<TabActionPayloadKind> = new Set<TabActionPayloadKind>([
  "focus",
  "read",
  "allow-read",
  "pin",
  "mute",
  "reload",
  "duplicate",
  "move",
  "discard",
  "group",
  "rename",
  "grant-rename",
  "navigate",
  "close",
  "move-to-window",
  "move-to-group",
  "ungroup-tab",
]);

export function tabRowKey(tabId: number): string {
  return `tab:${tabId}`;
}

/// One key per tab group so rename, color, collapse, ungroup, and close on the
/// same group never overlap, while another group keeps its own spinner.
export function tabGroupKey(groupId: number): string {
  return `group:${groupId}`;
}

export function revokeOriginKey(origin: string): string {
  return `revoke:${origin}`;
}

export function activityTabKey(tabId: number): string {
  return `activity:${tabId}`;
}

/// A message's URL button owns its own key so one link never blocks another
/// link or message, and a failure stays beside the link that failed.
export function messageUrlKey(messageId: number, url: string): string {
  return `message:${messageId}:${url}`;
}

/// The key a payload owns. Every row action on one tab shares `tab:<id>` so
/// only one runs at a time on that row; another tab or origin keeps its own
/// spinner and failure.
export function tabActionKey(payload: TabActionPayload): string {
  if (ROW_ACTIONS.has(payload.kind)) {
    return tabRowKey((payload as TabRowActionPayload).tab.id);
  }
  switch (payload.kind) {
    case "revoke":
      return revokeOriginKey(payload.origin);
    case "switch-activity":
      return activityTabKey(payload.tabId);
    case "message-open-url":
      return messageUrlKey(payload.messageId, payload.url);
    case "update-group":
    case "ungroup-group":
    case "close-group":
      return tabGroupKey(payload.group.id);
    default:
      return payload.kind;
  }
}

export type TabActionRequest = {
  requestId: number;
  key: string;
  payload: TabActionPayload;
};

export type TabActionFailure = {
  key: string;
  message: string;
  payload: TabActionPayload;
};

export type TabActionState = {
  /// Monotonic id across every action, reset, and retry.
  seq: number;
  pending: Record<string, TabActionRequest>;
  failures: Record<string, TabActionFailure>;
};

export const INITIAL_TAB_ACTION: TabActionState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type TabActionBegin = {
  started: boolean;
  requestId: number | null;
  state: TabActionState;
};

/// Starts one action. A repeat click on the key that is already working is
/// dropped; another key keeps its own spinner and failure untouched, and
/// starting an action clears only its own failure.
export function beginTabAction(
  state: TabActionState,
  payload: TabActionPayload,
): TabActionBegin {
  const key = tabActionKey(payload);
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
      pending: {
        ...state.pending,
        [key]: { requestId, key, payload },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its key.
export function isTabActionCurrent(
  state: TabActionState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest reply for this key landed, so its spinner clears.
export function tabActionDone(
  state: TabActionState,
  key: string,
  requestId: number,
): TabActionState {
  if (state.pending[key]?.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this key landed, so its spinner clears and the plain
/// error shows beside that control only. The failure keeps the pending
/// request's payload, not the current draft, so Try again replays exactly what
/// failed.
export function tabActionFailed(
  state: TabActionState,
  key: string,
  requestId: number,
  message: string,
): TabActionState {
  const request = state.pending[key];
  if (!request || request.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, message, payload: request.payload },
    },
  };
}

export type TabActionRetry = {
  requestId: number;
  payload: TabActionPayload;
  state: TabActionState;
} | null;

/// Starts one new request that replays the failed action's exact payload.
export function retryTabAction(
  state: TabActionState,
  key: string,
): TabActionRetry {
  const failure = state.failures[key];
  if (!failure) return null;
  const began = beginTabAction(state, failure.payload);
  if (!began.started || began.requestId === null) return null;
  return { requestId: began.requestId, payload: failure.payload, state: began.state };
}

/// Editing the rename or URL draft clears only that row's failure, leaving
/// every other key's spinner and failure untouched.
export function clearTabActionFailure(
  state: TabActionState,
  key: string,
): TabActionState {
  if (!state.failures[key]) return state;
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, failures };
}

export type TabActionView = {
  /// This key has a request in flight.
  busy: boolean;
  /// The payload kind in flight for this key, else null.
  action: TabActionPayloadKind | null;
  /// Plain failure for this key only, else null.
  error: string | null;
  /// The payload Try again replays for this key, else null.
  payload: TabActionPayload | null;
};

export function tabActionView(
  state: TabActionState,
  key: string,
): TabActionView {
  const request = state.pending[key];
  const failure = state.failures[key];
  return {
    busy: request !== undefined,
    action: request?.payload.kind ?? null,
    error: failure?.message ?? null,
    payload: failure?.payload ?? null,
  };
}

/// Leaving the Browser tabs panel drops every pending request and failure but
/// keeps `seq` monotonic so a reply for the previous panel can never settle a
/// fresh request.
export function resetTabActions(state: TabActionState): TabActionState {
  if (
    Object.keys(state.pending).length === 0 &&
    Object.keys(state.failures).length === 0
  ) {
    return state;
  }
  return { seq: state.seq, pending: {}, failures: {} };
}
