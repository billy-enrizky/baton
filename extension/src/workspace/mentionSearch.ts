import type { TabInfo } from "./browser";
import { mentionableTabs, parseMentionQuery } from "./tabMentions";

/// One explicit lifecycle for the composer @ mention search. A mention session
/// owns one browser tabs read (filtered client-side as the query changes) and
/// one debounced file search per query against the open thread or the draft
/// project cwd. Only the newest request id settles each channel, a failed
/// search ends its spinner and keeps the session for Try again, and a closed or
/// changed mention resets both channels while keeping the request id counter
/// monotonic so a late reply never paints another query.

export type MentionSearchScope =
  | { kind: "thread"; id: string }
  | { kind: "cwd"; path: string };

export type MentionSearchSession = {
  key: string;
  anchor: number;
  query: string;
  scope: MentionSearchScope | null;
};

export type MentionChannelPhase = "idle" | "loading" | "ready" | "error";

export type MentionChannel<T> = {
  requestId: number;
  phase: MentionChannelPhase;
  items: T;
  error: string | null;
};

export type MentionSearchState = {
  /// Monotonic id for the newest request, kept across resets.
  seq: number;
  key: string | null;
  anchor: number;
  query: string;
  scope: MentionSearchScope | null;
  tabs: MentionChannel<TabInfo[]>;
  files: MentionChannel<string[]>;
};

function idleChannel<T>(items: T): MentionChannel<T> {
  return { requestId: 0, phase: "idle", items, error: null };
}

export const INITIAL_MENTION_SEARCH: MentionSearchState = {
  seq: 0,
  key: null,
  anchor: 0,
  query: "",
  scope: null,
  tabs: idleChannel([]),
  files: idleChannel([]),
};

/// The file search scope: the open thread wins, else the draft project cwd.
export function mentionSearchScope(
  threadId: string | null | undefined,
  cwd: string,
): MentionSearchScope | null {
  const id = (threadId ?? "").trim();
  if (id) return { kind: "thread", id };
  const clean = (cwd ?? "").trim();
  if (clean) return { kind: "cwd", path: clean };
  return null;
}

export function mentionScopeLabel(scope: MentionSearchScope | null): string {
  if (scope === null) return "none";
  return scope.kind === "thread" ? `thread:${scope.id}` : `cwd:${scope.path}`;
}

/// A session is one @ anchor in one project or thread: typing within the same
/// mention keeps the loaded tabs and only refreshes the file search.
export function mentionSessionKey(
  anchor: number,
  scope: MentionSearchScope | null,
): string {
  return `${anchor}|${mentionScopeLabel(scope)}`;
}

export function mentionSearchSession(
  anchor: number,
  query: string,
  scope: MentionSearchScope | null,
): MentionSearchSession {
  return { key: mentionSessionKey(anchor, scope), anchor, query, scope };
}

export function mentionFilesAllowed(
  query: string,
  scope: MentionSearchScope | null,
): boolean {
  return scope !== null && !parseMentionQuery(query).tabsOnly;
}

/// The exact `files` RPC args for a mention session, so the draft composer can
/// mention files in its project before the first thread exists.
export function mentionFilesArgs(
  session: MentionSearchSession,
): Record<string, unknown> | null {
  if (session.scope === null) return null;
  const parsed = parseMentionQuery(session.query);
  const args: Record<string, unknown> = { query: parsed.text, limit: 8 };
  if (session.scope.kind === "thread") args.thread = session.scope.id;
  else args.cwd = session.scope.path;
  return args;
}

export type MentionSearchBegin = {
  state: MentionSearchState;
  tabsRequestId: number | null;
};

/// Opens a mention session and starts its one tabs read. Repeating the same
/// session is a no-op so a re-render can never restart the read or clear the
/// loaded tabs.
export function beginMentionSearch(
  state: MentionSearchState,
  session: MentionSearchSession,
): MentionSearchBegin {
  if (state.key === session.key) return { state, tabsRequestId: null };
  const tabsRequestId = state.seq + 1;
  return {
    tabsRequestId,
    state: {
      seq: tabsRequestId,
      key: session.key,
      anchor: session.anchor,
      query: session.query,
      scope: session.scope,
      tabs: {
        requestId: tabsRequestId,
        phase: "loading",
        items: [],
        error: null,
      },
      files: idleChannel([]),
    },
  };
}

export type MentionQueryUpdate = {
  state: MentionSearchState;
  filesRequestId: number | null;
};

/// Advances the session to a new query. A changed query invalidates any file
/// search for the previous query immediately; a tabs-only query drops the file
/// channel. A query that already owns a search does not start a second one.
export function updateMentionQuery(
  state: MentionSearchState,
  query: string,
): MentionQueryUpdate {
  if (state.key === null) return { state, filesRequestId: null };
  const allowed = mentionFilesAllowed(query, state.scope);
  if (state.query === query) {
    if (!allowed) {
      if (state.files.phase === "idle") return { state, filesRequestId: null };
      return {
        state: { ...state, files: idleChannel([]) },
        filesRequestId: null,
      };
    }
    if (state.files.phase === "idle") {
      const requestId = state.seq + 1;
      return {
        filesRequestId: requestId,
        state: {
          ...state,
          seq: requestId,
          files: { requestId, phase: "loading", items: [], error: null },
        },
      };
    }
    return { state, filesRequestId: null };
  }
  if (!allowed) {
    return {
      filesRequestId: null,
      state: { ...state, query, files: idleChannel([]) },
    };
  }
  const requestId = state.seq + 1;
  return {
    filesRequestId: requestId,
    state: {
      ...state,
      seq: requestId,
      query,
      files: { requestId, phase: "loading", items: [], error: null },
    },
  };
}

export type MentionSearchRetry = {
  state: MentionSearchState;
  requestId: number | null;
};

export function retryMentionTabs(state: MentionSearchState): MentionSearchRetry {
  if (state.key === null || state.tabs.phase !== "error") {
    return { state, requestId: null };
  }
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      seq: requestId,
      tabs: { requestId, phase: "loading", items: [], error: null },
    },
  };
}

export function retryMentionFiles(state: MentionSearchState): MentionSearchRetry {
  if (state.key === null || state.files.phase !== "error") {
    return { state, requestId: null };
  }
  if (!mentionFilesAllowed(state.query, state.scope)) {
    return { state, requestId: null };
  }
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      seq: requestId,
      files: { requestId, phase: "loading", items: [], error: null },
    },
  };
}

export function isMentionTabsCurrent(
  state: MentionSearchState,
  requestId: number,
): boolean {
  return state.tabs.phase === "loading" && state.tabs.requestId === requestId;
}

export function isMentionFilesCurrent(
  state: MentionSearchState,
  requestId: number,
): boolean {
  return state.files.phase === "loading" && state.files.requestId === requestId;
}

export function mentionTabsDone(
  state: MentionSearchState,
  requestId: number,
  tabs: TabInfo[],
): MentionSearchState {
  if (!isMentionTabsCurrent(state, requestId)) return state;
  return {
    ...state,
    tabs: { requestId, phase: "ready", items: tabs, error: null },
  };
}

export function mentionTabsFailed(
  state: MentionSearchState,
  requestId: number,
  message: string,
): MentionSearchState {
  if (!isMentionTabsCurrent(state, requestId)) return state;
  return {
    ...state,
    tabs: { requestId, phase: "error", items: [], error: message },
  };
}

export function mentionFilesDone(
  state: MentionSearchState,
  requestId: number,
  files: string[],
): MentionSearchState {
  if (!isMentionFilesCurrent(state, requestId)) return state;
  return {
    ...state,
    files: { requestId, phase: "ready", items: files, error: null },
  };
}

export function mentionFilesFailed(
  state: MentionSearchState,
  requestId: number,
  message: string,
): MentionSearchState {
  if (!isMentionFilesCurrent(state, requestId)) return state;
  return {
    ...state,
    files: { requestId, phase: "error", items: [], error: message },
  };
}

export function resetMentionSearch(state: MentionSearchState): MentionSearchState {
  if (
    state.key === null &&
    state.tabs.phase === "idle" &&
    state.files.phase === "idle"
  ) {
    return state;
  }
  return {
    seq: state.seq,
    key: null,
    anchor: 0,
    query: "",
    scope: null,
    tabs: idleChannel([]),
    files: idleChannel([]),
  };
}

export type MentionSearchView = {
  tabs: TabInfo[];
  files: string[];
  tabsBusy: boolean;
  filesBusy: boolean;
  tabsError: string | null;
  filesError: string | null;
  filesEnabled: boolean;
  emptyText: string | null;
};

/// Projects the search state for the @ menu on screen. Tabs filter
/// synchronously from the session's loaded list, while a file query that has
/// not settled yet shows the loading spinner instead of the previous query's
/// results or a premature no-match message.
export function mentionSearchView(
  state: MentionSearchState,
  session: MentionSearchSession | null,
): MentionSearchView {
  if (session === null) {
    return {
      tabs: [],
      files: [],
      tabsBusy: false,
      filesBusy: false,
      tabsError: null,
      filesError: null,
      filesEnabled: false,
      emptyText: null,
    };
  }
  const parsed = parseMentionQuery(session.query);
  const filesEnabled = mentionFilesAllowed(session.query, session.scope);
  const matched = state.key === session.key;

  let tabs: TabInfo[] = [];
  let tabsBusy = false;
  let tabsError: string | null = null;
  if (!matched || state.tabs.phase === "loading" || state.tabs.phase === "idle") {
    tabsBusy = true;
  } else if (state.tabs.phase === "error") {
    tabsError = state.tabs.error ?? "Could not read browser tabs.";
  } else {
    tabs = mentionableTabs(state.tabs.items, parsed);
  }

  let files: string[] = [];
  let filesBusy = false;
  let filesError: string | null = null;
  if (filesEnabled) {
    if (!matched || state.query !== session.query) {
      filesBusy = true;
    } else if (state.files.phase === "loading" || state.files.phase === "idle") {
      filesBusy = true;
    } else if (state.files.phase === "error") {
      filesError = state.files.error ?? "Could not search files.";
    } else {
      files = state.files.items;
    }
  }

  const emptyText =
    !tabsBusy &&
    !filesBusy &&
    tabsError === null &&
    filesError === null &&
    tabs.length === 0 &&
    files.length === 0
      ? filesEnabled
        ? "No matching tabs or files"
        : "No matching tabs"
      : null;

  return {
    tabs,
    files,
    tabsBusy,
    filesBusy,
    tabsError,
    filesError,
    filesEnabled,
    emptyText,
  };
}
