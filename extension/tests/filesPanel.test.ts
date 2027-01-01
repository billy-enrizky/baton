import { describe, expect, it } from "bun:test";
import {
  INITIAL_FILES_PANEL,
  beginFilesGrep,
  beginFilesList,
  beginFilesSearch,
  clearFilesFailure,
  clearFilesSearch,
  filesGrepDone,
  filesGrepFailed,
  filesListDone,
  filesListFailed,
  filesPanelView,
  filesScopeKey,
  filesSearchDone,
  filesSearchFailed,
  isFilesRequestCurrent,
  resetFilesPanel,
  type FilesPanelState,
} from "../src/workspace/filesPanel";
import type { FileListing, GrepListing } from "../src/workspace/catalog";

const SCOPE_A = filesScopeKey("thread-a", "/repo-a");
const SCOPE_B = filesScopeKey("thread-b", "/repo-b");

function listing(files: string[], truncated = false): FileListing {
  return { files, truncated, capped: false };
}

function grep(matches: GrepListing["matches"]): GrepListing {
  return { matches, truncated: false };
}

function impossible(): never {
  throw new Error("this request should not have started");
}

describe("files panel model", () => {
  it("keys a scope by the open thread first, then the cwd", () => {
    expect(filesScopeKey("thread-a", "/repo-a")).toBe("thread:thread-a");
    expect(filesScopeKey(null, " /repo-a ")).toBe("cwd:/repo-a");
    expect(filesScopeKey(undefined, "")).toBe("");
    expect(filesScopeKey("  ", "   ")).toBe("");
  });

  it("asks the panel to load the active scope immediately", () => {
    expect(filesPanelView(INITIAL_FILES_PANEL, SCOPE_A)).toEqual({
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
      loading: true,
      needsLoad: true,
    });
  });

  it("returns an all-idle view for an empty scope", () => {
    expect(filesPanelView(INITIAL_FILES_PANEL, "")).toEqual({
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
    });
  });

  it("starts one list request and marks only that scope busy", () => {
    const begin = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!begin) return impossible();
    expect(begin.request).toEqual({
      requestId: 1,
      channel: "list",
      scopeKey: SCOPE_A,
      query: "",
    });
    const view = filesPanelView(begin.state, SCOPE_A);
    expect(view.listBusy).toBe(true);
    expect(view.needsLoad).toBe(false);
    expect(view.loading).toBe(true);
    expect(filesPanelView(begin.state, SCOPE_B).listBusy).toBe(false);
  });

  it("drops a repeat list while the same scope is already listing", () => {
    const first = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!first) return impossible();
    const second = beginFilesList(first.state, SCOPE_A, true);
    expect(second).toBeNull();
    expect(first.state.seq).toBe(1);
  });

  it("drops a non-forced list once the scope has loaded and lets force refresh", () => {
    const begin = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!begin) return impossible();
    const loaded = filesListDone(
      begin.state,
      begin.request,
      listing(["src/main.rs"]),
    );
    expect(beginFilesList(loaded, SCOPE_A)).toBeNull();
    const forced = beginFilesList(loaded, SCOPE_A, true);
    if (!forced) return impossible();
    expect(forced.request.requestId).toBe(2);
    expect(filesPanelView(forced.state, SCOPE_A).listBusy).toBe(true);
  });

  it("ignores a list for an empty scope", () => {
    expect(beginFilesList(INITIAL_FILES_PANEL, "")).toBeNull();
    expect(beginFilesList(INITIAL_FILES_PANEL, "   ")).toBeNull();
  });

  it("supersedes a pending list when the scope changes", () => {
    const first = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!first) return impossible();
    const second = beginFilesList(first.state, SCOPE_B);
    if (!second) return impossible();
    expect(second.request.requestId).toBe(2);
    expect(isFilesRequestCurrent(second.state, first.request)).toBe(false);
    expect(isFilesRequestCurrent(second.state, second.request)).toBe(true);
    expect(filesPanelView(second.state, SCOPE_A).listBusy).toBe(false);
    expect(filesPanelView(second.state, SCOPE_B).listBusy).toBe(true);
  });

  it("settles only the newest list request and stores its listing for its scope", () => {
    const first = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!first) return impossible();
    const second = beginFilesList(first.state, SCOPE_B);
    if (!second) return impossible();
    const stale = filesListDone(second.state, first.request, listing(["old.md"]));
    expect(stale).toBe(second.state);
    const done = filesListDone(second.state, second.request, listing(["new.md"]));
    const view = filesPanelView(done, SCOPE_B);
    expect(view.listBusy).toBe(false);
    expect(view.loaded).toBe(true);
    expect(view.needsLoad).toBe(false);
    expect(view.loading).toBe(false);
    expect(view.listing).toEqual(listing(["new.md"]));
    expect(filesPanelView(done, SCOPE_A).listing).toBeNull();
  });

  it("a stale list reply never clears a newer spinner", () => {
    const first = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!first) return impossible();
    const second = beginFilesList(first.state, SCOPE_B);
    if (!second) return impossible();
    const after = filesListFailed(second.state, first.request, "timeout");
    expect(after).toBe(second.state);
    expect(filesPanelView(after, SCOPE_B).listBusy).toBe(true);
    expect(filesPanelView(after, SCOPE_B).listError).toBeNull();
  });

  it("a failed list ends its spinner, keeps the same-scope listing, and does not loop", () => {
    const begin = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!begin) return impossible();
    const loaded = filesListDone(begin.state, begin.request, listing(["a.md"]));
    const refresh = beginFilesList(loaded, SCOPE_A, true);
    if (!refresh) return impossible();
    const failed = filesListFailed(refresh.state, refresh.request, "timeout");
    const view = filesPanelView(failed, SCOPE_A);
    expect(view.listBusy).toBe(false);
    expect(view.listError).toBe("timeout");
    expect(view.listing).toEqual(listing(["a.md"]));
    expect(view.loaded).toBe(true);
    expect(view.needsLoad).toBe(false);
    expect(view.loading).toBe(false);
    expect(beginFilesList(failed, SCOPE_A)).toBeNull();
    const retry = beginFilesList(failed, SCOPE_A, true);
    if (!retry) return impossible();
    expect(retry.request.requestId).toBe(3);
    expect(filesPanelView(retry.state, SCOPE_A).listError).toBeNull();
  });

  it("a failed first list drops a listing from another scope", () => {
    const first = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!first) return impossible();
    const loaded = filesListDone(first.state, first.request, listing(["a.md"]));
    const other = beginFilesList(loaded, SCOPE_B);
    if (!other) return impossible();
    const failed = filesListFailed(other.state, other.request, "timeout");
    expect(failed.listing).toBeNull();
    expect(filesPanelView(failed, SCOPE_B).listError).toBe("timeout");
    expect(filesPanelView(failed, SCOPE_A).listing).toBeNull();
  });

  it("a failed list clears its failure on the next successful list", () => {
    const begin = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!begin) return impossible();
    const failed = filesListFailed(begin.state, begin.request, "timeout");
    const retry = beginFilesList(failed, SCOPE_A, true);
    if (!retry) return impossible();
    const done = filesListDone(retry.state, retry.request, listing(["a.md"]));
    expect(filesPanelView(done, SCOPE_A).listError).toBeNull();
  });

  it("starts a search without waiting on a list in flight", () => {
    const list = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!list) return impossible();
    const search = beginFilesSearch(list.state, SCOPE_A, " demo ");
    if (!search) return impossible();
    expect(search.request).toEqual({
      requestId: 2,
      channel: "search",
      scopeKey: SCOPE_A,
      query: "demo",
    });
    const view = filesPanelView(search.state, SCOPE_A);
    expect(view.listBusy).toBe(true);
    expect(view.searchBusy).toBe(true);
  });

  it("ignores a search with an empty query", () => {
    expect(beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "")).toBeNull();
    expect(beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "   ")).toBeNull();
  });

  it("drops a repeat search for the same query and supersedes a different one", () => {
    const first = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!first) return impossible();
    expect(beginFilesSearch(first.state, SCOPE_A, "demo")).toBeNull();
    const second = beginFilesSearch(first.state, SCOPE_A, "other");
    if (!second) return impossible();
    expect(second.request.requestId).toBe(2);
    expect(isFilesRequestCurrent(second.state, first.request)).toBe(false);
    expect(filesPanelView(second.state, SCOPE_A).searchBusy).toBe(true);
  });

  it("stores search rows for their query and scope and clears the failure", () => {
    const begin = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!begin) return impossible();
    const failed = filesSearchFailed(begin.state, begin.request, "timeout");
    expect(failed.failures.search).toEqual({
      channel: "search",
      scopeKey: SCOPE_A,
      query: "demo",
      message: "timeout",
    });
    expect(filesPanelView(failed, SCOPE_A).searchError).toBe("timeout");
    const retry = beginFilesSearch(failed, SCOPE_A, "demo");
    if (!retry) return impossible();
    expect(retry.state.failures.search).toBeUndefined();
    expect(filesPanelView(retry.state, SCOPE_A).searchError).toBeNull();
    const done = filesSearchDone(
      retry.state,
      retry.request,
      listing(["demo.txt"], true),
    );
    const view = filesPanelView(done, SCOPE_A);
    expect(view.searchBusy).toBe(false);
    expect(view.search).toEqual({
      scopeKey: SCOPE_A,
      query: "demo",
      files: ["demo.txt"],
      truncated: true,
    });
    expect(view.searchError).toBeNull();
  });

  it("a stale search reply never paints or clears a newer spinner", () => {
    const first = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!first) return impossible();
    const second = beginFilesSearch(first.state, SCOPE_A, "other");
    if (!second) return impossible();
    const stale = filesSearchDone(second.state, first.request, listing(["demo.txt"]));
    expect(stale).toBe(second.state);
    const staleFail = filesSearchFailed(second.state, first.request, "timeout");
    expect(staleFail).toBe(second.state);
    expect(filesPanelView(staleFail, SCOPE_A).searchError).toBeNull();
  });

  it("keeps a search failure for its own scope only", () => {
    const begin = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!begin) return impossible();
    const failed = filesSearchFailed(begin.state, begin.request, "timeout");
    expect(filesPanelView(failed, SCOPE_A).searchError).toBe("timeout");
    expect(filesPanelView(failed, SCOPE_B).searchError).toBeNull();
  });

  it("starts, settles, and fails a grep with its own scope and query", () => {
    const begin = beginFilesGrep(INITIAL_FILES_PANEL, SCOPE_A, "probe line");
    if (!begin) return impossible();
    expect(begin.request).toEqual({
      requestId: 1,
      channel: "grep",
      scopeKey: SCOPE_A,
      query: "probe line",
    });
    expect(filesPanelView(begin.state, SCOPE_A).grepBusy).toBe(true);
    const done = filesGrepDone(
      begin.state,
      begin.request,
      grep([{ path: "demo.txt", line: 2, text: "probe line 002" }]),
    );
    const view = filesPanelView(done, SCOPE_A);
    expect(view.grepBusy).toBe(false);
    expect(view.grep).toEqual({
      scopeKey: SCOPE_A,
      query: "probe line",
      matches: [{ path: "demo.txt", line: 2, text: "probe line 002" }],
    });
    const again = beginFilesGrep(done, SCOPE_A, "probe line");
    if (!again) return impossible();
    const failed = filesGrepFailed(again.state, again.request, "timeout");
    expect(failed.failures.grep).toEqual({
      channel: "grep",
      scopeKey: SCOPE_A,
      query: "probe line",
      message: "timeout",
    });
    expect(filesPanelView(failed, SCOPE_A).grepError).toBe("timeout");
    expect(filesPanelView(failed, SCOPE_A).grep).toEqual(view.grep);
  });

  it("drops a repeat grep for the same query and supersedes a different one", () => {
    const first = beginFilesGrep(INITIAL_FILES_PANEL, SCOPE_A, "one");
    if (!first) return impossible();
    expect(beginFilesGrep(first.state, SCOPE_A, "one")).toBeNull();
    const second = beginFilesGrep(first.state, SCOPE_A, "two");
    if (!second) return impossible();
    expect(second.request.requestId).toBe(2);
    expect(isFilesRequestCurrent(second.state, first.request)).toBe(false);
  });

  it("clears only the named channel's failure", () => {
    const list = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!list) return impossible();
    let state: FilesPanelState = filesListFailed(list.state, list.request, "list down");
    const search = beginFilesSearch(state, SCOPE_A, "demo");
    if (!search) return impossible();
    state = filesSearchFailed(search.state, search.request, "search down");
    expect(state.failures.list).toEqual({
      channel: "list",
      scopeKey: SCOPE_A,
      query: "",
      message: "list down",
    });
    const cleared = clearFilesFailure(state, "list");
    expect(cleared.failures.list).toBeUndefined();
    expect(filesPanelView(cleared, SCOPE_A).listError).toBeNull();
    expect(filesPanelView(cleared, SCOPE_A).searchError).toBe("search down");
    expect(clearFilesFailure(cleared, "list")).toBe(cleared);
  });

  it("editing the filter clears the previous search rows and failure only", () => {
    const list = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!list) return impossible();
    const listFailed = filesListFailed(list.state, list.request, "list down");
    const search = beginFilesSearch(listFailed, SCOPE_A, "demo");
    if (!search) return impossible();
    const done = filesSearchDone(
      search.state,
      search.request,
      listing(["demo.txt"]),
    );
    const clearedRows = clearFilesSearch(done);
    expect(filesPanelView(clearedRows, SCOPE_A).search).toBeNull();
    expect(clearFilesSearch(clearedRows)).toBe(clearedRows);
    const second = beginFilesSearch(done, SCOPE_A, "other");
    if (!second) return impossible();
    const failed = filesSearchFailed(second.state, second.request, "timeout");
    expect(filesPanelView(failed, SCOPE_A).searchError).toBe("timeout");
    const clearedFailure = clearFilesSearch(failed);
    expect(filesPanelView(clearedFailure, SCOPE_A).searchError).toBeNull();
    expect(filesPanelView(clearedFailure, SCOPE_A).search).toBeNull();
    expect(filesPanelView(clearedFailure, SCOPE_A).listError).toBe("list down");
    expect(clearFilesSearch(clearedFailure)).toBe(clearedFailure);
  });

  it("clears a search failure on edit without touching an in-flight search", () => {
    const search = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!search) return impossible();
    const cleared = clearFilesSearch(search.state);
    expect(cleared).toBe(search.state);
    expect(filesPanelView(cleared, SCOPE_A).searchBusy).toBe(true);
  });

  it("resets every channel and result while keeping the request id monotonic", () => {
    const list = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!list) return impossible();
    const loaded = filesListDone(list.state, list.request, listing(["a.md"]));
    const search = beginFilesSearch(loaded, SCOPE_A, "demo");
    if (!search) return impossible();
    const searched = filesSearchDone(
      search.state,
      search.request,
      listing(["demo.txt"]),
    );
    const failing = beginFilesSearch(searched, SCOPE_A, "other");
    if (!failing) return impossible();
    const failed = filesSearchFailed(failing.state, failing.request, "timeout");
    const grepBegin = beginFilesGrep(failed, SCOPE_A, "probe line");
    if (!grepBegin) return impossible();
    const grepped = filesGrepDone(
      grepBegin.state,
      grepBegin.request,
      grep([{ path: "demo.txt", line: 2, text: "probe line 002" }]),
    );
    const refreshing = beginFilesList(grepped, SCOPE_A, true);
    if (!refreshing) return impossible();
    const before = refreshing.state;
    expect(before.pending.list).toBeDefined();
    expect(before.failures.search).toBeDefined();
    expect(before.listing).not.toBeNull();
    expect(before.search).not.toBeNull();
    expect(before.grep).not.toBeNull();
    const reset = resetFilesPanel(before);
    expect(reset.seq).toBe(before.seq);
    expect(reset.pending).toEqual({});
    expect(reset.listing).toBeNull();
    expect(reset.search).toBeNull();
    expect(reset.grep).toBeNull();
    expect(reset.failures).toEqual({});
    expect(reset.loadedScopeKey).toBe("");
    expect(filesPanelView(reset, SCOPE_A).needsLoad).toBe(true);
    expect(resetFilesPanel(reset)).toBe(reset);
    const fresh = beginFilesList(reset, SCOPE_A);
    if (!fresh) return impossible();
    expect(fresh.request.requestId).toBe(before.seq + 1);
  });

  it("a reply from before a reset never matches a fresh request", () => {
    const list = beginFilesList(INITIAL_FILES_PANEL, SCOPE_A);
    if (!list) return impossible();
    const reset = resetFilesPanel(list.state);
    const fresh = beginFilesList(reset, SCOPE_A);
    if (!fresh) return impossible();
    expect(isFilesRequestCurrent(fresh.state, list.request)).toBe(false);
    const stale = filesListDone(fresh.state, list.request, listing(["stale.md"]));
    expect(stale).toBe(fresh.state);
  });

  it("hides a search or grep failure whose query was replaced by an edit", () => {
    const search = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!search) return impossible();
    const failed = filesSearchFailed(search.state, search.request, "timeout");
    expect(filesPanelView(failed, SCOPE_A, { search: "demo" }).searchError).toBe(
      "timeout",
    );
    expect(filesPanelView(failed, SCOPE_A, { search: "dem" }).searchError).toBeNull();
    const grepBegin = beginFilesGrep(failed, SCOPE_A, "probe line");
    if (!grepBegin) return impossible();
    const grepFailed = filesGrepFailed(grepBegin.state, grepBegin.request, "timeout");
    expect(
      filesPanelView(grepFailed, SCOPE_A, { grep: "probe line" }).grepError,
    ).toBe("timeout");
    expect(
      filesPanelView(grepFailed, SCOPE_A, { grep: "probe" }).grepError,
    ).toBeNull();
    expect(filesPanelView(grepFailed, SCOPE_A).searchError).toBe("timeout");
  });

  it("keeps a busy channel from blocking another channel's view", () => {
    const search = beginFilesSearch(INITIAL_FILES_PANEL, SCOPE_A, "demo");
    if (!search) return impossible();
    const view = filesPanelView(search.state, SCOPE_A);
    expect(view.searchBusy).toBe(true);
    expect(view.listBusy).toBe(false);
    expect(view.grepBusy).toBe(false);
    expect(view.needsLoad).toBe(true);
    expect(view.loading).toBe(true);
    const list = beginFilesList(search.state, SCOPE_A);
    if (!list) return impossible();
    const both = filesPanelView(list.state, SCOPE_A);
    expect(both.listBusy).toBe(true);
    expect(both.searchBusy).toBe(true);
  });
});
