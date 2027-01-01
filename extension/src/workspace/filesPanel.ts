import type { FileListing, GrepListing, GrepMatch } from "./catalog";

/// One explicit keyed lifecycle for the Files panel reads (`list`, `search`,
/// `grep`). Every channel owns at most one in-flight request for the scope on
/// screen, its own failure with the exact query for Try again, and only the
/// newest request id can settle it. A repeat click on a busy channel is
/// dropped, another channel runs at the same time without clearing the first,
/// a stale or other-scope reply never paints or clears a spinner, and changing
/// project or thread clears every channel while keeping `seq` monotonic.

export type FilesChannel = "list" | "search" | "grep";

export type FilesRequest = {
  requestId: number;
  channel: FilesChannel;
  scopeKey: string;
  query: string;
};

export type FilesFailure = {
  channel: FilesChannel;
  scopeKey: string;
  query: string;
  message: string;
};

export type FilesSearchResult = {
  scopeKey: string;
  query: string;
  files: string[];
  truncated: boolean;
};

export type FilesGrepResult = {
  scopeKey: string;
  query: string;
  matches: GrepMatch[];
};

export type FilesPanelState = {
  /// Monotonic request id across every channel; a reset keeps it so a late
  /// reply never matches a fresh request.
  seq: number;
  /// In-flight request per channel, at most one each.
  pending: Partial<Record<FilesChannel, FilesRequest>>;
  /// Newest successful listing and the scope it belongs to.
  listing: { scopeKey: string; listing: FileListing } | null;
  /// Scope whose list attempt settled (success or failure) so the auto-load
  /// effect does not retry a failed scope in a loop.
  loadedScopeKey: string;
  /// Newest successful filter search and the query it answered.
  search: FilesSearchResult | null;
  /// Newest successful content search and the query it answered.
  grep: FilesGrepResult | null;
  /// Newest failure per channel, with the exact scope and query for Try again.
  failures: Partial<Record<FilesChannel, FilesFailure>>;
};

export const INITIAL_FILES_PANEL: FilesPanelState = {
  seq: 0,
  pending: {},
  listing: null,
  loadedScopeKey: "",
  search: null,
  grep: null,
  failures: {},
};

/// The scope the Files panel reads for: an open thread wins over its cwd so a
/// worktree thread and its project stay separate.
export function filesScopeKey(
  threadId: string | null | undefined,
  cwd: string,
): string {
  const id = (threadId ?? "").trim();
  if (id) return `thread:${id}`;
  const clean = cwd.trim();
  return clean ? `cwd:${clean}` : "";
}

function without<V>(record: Record<string, V>, key: string): Record<string, V> {
  if (record[key] === undefined) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

export type FilesBegin = {
  request: FilesRequest;
  state: FilesPanelState;
} | null;

/// Starts one listing for `scopeKey`. A repeat Refresh while that scope is
/// already listing is dropped; `force` bypasses the already-loaded check; a
/// listing for another scope is superseded so a thread switch never waits for
/// the previous project's reply.
export function beginFilesList(
  state: FilesPanelState,
  scopeKey: string,
  force = false,
): FilesBegin {
  const key = scopeKey.trim();
  if (!key) return null;
  const pending = state.pending.list;
  if (pending && pending.scopeKey === key) return null;
  if (pending === undefined && !force && state.loadedScopeKey === key) {
    return null;
  }
  return startFilesChannel(state, "list", key, "");
}

/// Starts one filter search for `scopeKey` and `query`. A repeat click for the
/// query already searching is dropped; a different query supersedes the
/// in-flight one so only the newest search can paint.
export function beginFilesSearch(
  state: FilesPanelState,
  scopeKey: string,
  query: string,
): FilesBegin {
  return beginFilesQuery(state, "search", scopeKey, query);
}

/// Starts one content search for `scopeKey` and `query` with the same rules as
/// the filter search.
export function beginFilesGrep(
  state: FilesPanelState,
  scopeKey: string,
  query: string,
): FilesBegin {
  return beginFilesQuery(state, "grep", scopeKey, query);
}

function beginFilesQuery(
  state: FilesPanelState,
  channel: "search" | "grep",
  scopeKey: string,
  query: string,
): FilesBegin {
  const key = scopeKey.trim();
  const clean = query.trim();
  if (!key || !clean) return null;
  const pending = state.pending[channel];
  if (pending && pending.scopeKey === key && pending.query === clean) {
    return null;
  }
  return startFilesChannel(state, channel, key, clean);
}

function startFilesChannel(
  state: FilesPanelState,
  channel: FilesChannel,
  scopeKey: string,
  query: string,
): FilesBegin {
  const requestId = state.seq + 1;
  return {
    request: { requestId, channel, scopeKey, query },
    state: {
      ...state,
      seq: requestId,
      pending: {
        ...state.pending,
        [channel]: { requestId, channel, scopeKey, query },
      },
      failures: without(state.failures, channel),
    },
  };
}

/// True only while `request` is still the newest request for its channel.
export function isFilesRequestCurrent(
  state: FilesPanelState,
  request: FilesRequest,
): boolean {
  return state.pending[request.channel]?.requestId === request.requestId;
}

/// The newest listing landed: it becomes the panel's listing for its scope,
/// that scope is marked loaded, and any list failure is cleared.
export function filesListDone(
  state: FilesPanelState,
  request: FilesRequest,
  listing: FileListing,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "list"),
    listing: { scopeKey: request.scopeKey, listing },
    loadedScopeKey: request.scopeKey,
    failures: without(state.failures, "list"),
  };
}

/// The newest listing failed: its spinner clears, its plain error shows with
/// Try again for the same scope, the scope counts as loaded so the auto-load
/// effect does not loop, and a listing already loaded for this scope stays on
/// screen.
export function filesListFailed(
  state: FilesPanelState,
  request: FilesRequest,
  message: string,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "list"),
    listing:
      state.listing && state.listing.scopeKey === request.scopeKey
        ? state.listing
        : null,
    loadedScopeKey: request.scopeKey,
    failures: {
      ...state.failures,
      list: {
        channel: "list",
        scopeKey: request.scopeKey,
        query: "",
        message,
      },
    },
  };
}

/// The newest filter search landed: its rows and query replace the previous
/// result and its failure clears.
export function filesSearchDone(
  state: FilesPanelState,
  request: FilesRequest,
  result: FileListing,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "search"),
    search: {
      scopeKey: request.scopeKey,
      query: request.query,
      files: result.files,
      truncated: result.truncated,
    },
    failures: without(state.failures, "search"),
  };
}

/// The newest filter search failed: its spinner clears and its plain error
/// keeps the query and scope for Try again.
export function filesSearchFailed(
  state: FilesPanelState,
  request: FilesRequest,
  message: string,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "search"),
    failures: {
      ...state.failures,
      search: {
        channel: "search",
        scopeKey: request.scopeKey,
        query: request.query,
        message,
      },
    },
  };
}

/// The newest content search landed: its matches and query replace the
/// previous result and its failure clears.
export function filesGrepDone(
  state: FilesPanelState,
  request: FilesRequest,
  result: GrepListing,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "grep"),
    grep: {
      scopeKey: request.scopeKey,
      query: request.query,
      matches: result.matches,
    },
    failures: without(state.failures, "grep"),
  };
}

/// The newest content search failed: its spinner clears and its plain error
/// keeps the query and scope for Try again.
export function filesGrepFailed(
  state: FilesPanelState,
  request: FilesRequest,
  message: string,
): FilesPanelState {
  if (!isFilesRequestCurrent(state, request)) return state;
  return {
    ...state,
    pending: without(state.pending, "grep"),
    failures: {
      ...state.failures,
      grep: {
        channel: "grep",
        scopeKey: request.scopeKey,
        query: request.query,
        message,
      },
    },
  };
}

/// Clears one channel's failure (for example when its query is edited).
export function clearFilesFailure(
  state: FilesPanelState,
  channel: FilesChannel,
): FilesPanelState {
  if (state.failures[channel] === undefined) return state;
  return { ...state, failures: without(state.failures, channel) };
}

/// Editing the filter hides the previous filter search and its failure; an
/// in-flight search still settles while the typed query no longer matches it.
export function clearFilesSearch(state: FilesPanelState): FilesPanelState {
  if (state.search === null && state.failures.search === undefined) return state;
  return {
    ...state,
    search: null,
    failures: without(state.failures, "search"),
  };
}

/// A project or thread change clears every channel and result while keeping
/// `seq` monotonic so a late reply never matches a fresh request.
export function resetFilesPanel(state: FilesPanelState): FilesPanelState {
  if (
    Object.keys(state.pending).length === 0 &&
    state.listing === null &&
    state.loadedScopeKey === "" &&
    state.search === null &&
    state.grep === null &&
    Object.keys(state.failures).length === 0
  ) {
    return state;
  }
  return { ...INITIAL_FILES_PANEL, seq: state.seq };
}

export type FilesPanelView = {
  listBusy: boolean;
  searchBusy: boolean;
  grepBusy: boolean;
  listError: string | null;
  searchError: string | null;
  grepError: string | null;
  listing: FileListing | null;
  search: FilesSearchResult | null;
  grep: FilesGrepResult | null;
  loaded: boolean;
  loading: boolean;
  needsLoad: boolean;
};

/// Projects the file panel state for the scope on screen. Results, failures,
/// and busy flags that belong to another scope never paint. A search or grep
/// failure only paints while its query is still the one typed in the input:
/// an edit clears the old failure, and a request that fails after the edit
/// lands with the query the user already replaced, so it stays hidden.
/// `loading` shows the loading line while this scope's first listing is in
/// flight or about to start, and `needsLoad` lets the panel effect start one
/// listing per scope.
export function filesPanelView(
  state: FilesPanelState,
  scopeKey: string,
  typed: { search?: string; grep?: string } = {},
): FilesPanelView {
  if (!scopeKey) {
    return {
      listBusy: false,
      searchBusy: false,
      grepBusy: false,
      listError: null,
      searchError: null,
      grepError: null,
      listing: null,
      search: null,
      grep: null,
      loaded: false,
      loading: false,
      needsLoad: false,
    };
  }
  const busy = (channel: FilesChannel) =>
    state.pending[channel]?.scopeKey === scopeKey;
  const failure = (channel: FilesChannel) => {
    const entry = state.failures[channel];
    if (!entry || entry.scopeKey !== scopeKey) return null;
    if (channel === "list") return entry.message;
    const current = typed[channel];
    if (current !== undefined && current.trim() !== entry.query) return null;
    return entry.message;
  };
  const listing =
    state.listing?.scopeKey === scopeKey ? state.listing.listing : null;
  const search = state.search?.scopeKey === scopeKey ? state.search : null;
  const grep = state.grep?.scopeKey === scopeKey ? state.grep : null;
  const listBusy = busy("list");
  const loaded = state.loadedScopeKey === scopeKey;
  const listError = failure("list");
  const needsLoad = !loaded && !listBusy;
  return {
    listBusy,
    searchBusy: busy("search"),
    grepBusy: busy("grep"),
    listError,
    searchError: failure("search"),
    grepError: failure("grep"),
    listing,
    search,
    grep,
    loaded,
    loading: listing === null && listError === null && (listBusy || needsLoad),
    needsLoad,
  };
}
