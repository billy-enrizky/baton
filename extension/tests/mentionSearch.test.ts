import { describe, expect, it } from "bun:test";
import {
  INITIAL_MENTION_SEARCH,
  beginMentionSearch,
  isMentionFilesCurrent,
  isMentionTabsCurrent,
  mentionFilesAllowed,
  mentionFilesArgs,
  mentionFilesDone,
  mentionFilesFailed,
  mentionScopeLabel,
  mentionSearchScope,
  mentionSearchSession,
  mentionSearchView,
  mentionSessionKey,
  mentionTabsDone,
  mentionTabsFailed,
  resetMentionSearch,
  retryMentionFiles,
  retryMentionTabs,
  updateMentionQuery,
} from "../src/workspace/mentionSearch";
import type { TabInfo } from "../src/workspace/browser";

function tab(id: number, title: string, url: string, active = false): TabInfo {
  return {
    id,
    windowId: 1,
    title,
    url,
    active,
    pinned: false,
    muted: false,
    discarded: false,
    incognito: false,
    groupId: -1,
    index: id,
  };
}

const TABS = [
  tab(1, "Example docs", "https://example.com/docs"),
  tab(2, "Baton fixture", "http://127.0.0.1:9/fixture", true),
];

function opened(query = "dem", scope = mentionSearchScope(null, "/work/project")) {
  const session = mentionSearchSession(0, query, scope);
  const begun = beginMentionSearch(INITIAL_MENTION_SEARCH, session);
  return { session, state: begun.state, tabsRequestId: begun.tabsRequestId! };
}

function withFiles(query = "dem", scope = mentionSearchScope(null, "/work/project")) {
  const base = opened(query, scope);
  const updated = updateMentionQuery(base.state, query);
  return {
    ...base,
    state: updated.state,
    filesRequestId: updated.filesRequestId!,
  };
}

describe("mention search model", () => {
  it("starts idle with no busy channel or empty message", () => {
    expect(mentionSearchView(INITIAL_MENTION_SEARCH, null)).toEqual({
      tabs: [],
      files: [],
      tabsBusy: false,
      filesBusy: false,
      tabsError: null,
      filesError: null,
      filesEnabled: false,
      emptyText: null,
    });
  });

  it("scopes a mention to the open thread, else the draft project cwd", () => {
    expect(mentionSearchScope("t1", "/work/a")).toEqual({ kind: "thread", id: "t1" });
    expect(mentionSearchScope(null, " /work/a ")).toEqual({ kind: "cwd", path: "/work/a" });
    expect(mentionSearchScope(undefined, "")).toBeNull();
    expect(mentionScopeLabel(null)).toBe("none");
    expect(mentionScopeLabel({ kind: "thread", id: "t1" })).toBe("thread:t1");
    expect(mentionScopeLabel({ kind: "cwd", path: "/work/a" })).toBe("cwd:/work/a");
  });

  it("keeps one session key across queries and changes it with the anchor or scope", () => {
    expect(mentionSessionKey(3, { kind: "cwd", path: "/work/a" })).toBe(
      mentionSessionKey(3, { kind: "cwd", path: "/work/a" }),
    );
    expect(mentionSessionKey(3, { kind: "cwd", path: "/work/a" })).not.toBe(
      mentionSessionKey(4, { kind: "cwd", path: "/work/a" }),
    );
    expect(mentionSessionKey(3, { kind: "cwd", path: "/work/a" })).not.toBe(
      mentionSessionKey(3, { kind: "thread", id: "t1" }),
    );
  });

  it("searches files only when a scope exists and the query is not tabs-only", () => {
    expect(mentionFilesAllowed("dem", mentionSearchScope(null, "/work/a"))).toBe(true);
    expect(mentionFilesAllowed("tab:", mentionSearchScope(null, "/work/a"))).toBe(false);
    expect(mentionFilesAllowed("dem", null)).toBe(false);
  });

  it("builds files args for the open thread or the draft project cwd", () => {
    const thread = mentionSearchSession(0, "dem", { kind: "thread", id: "t1" });
    expect(mentionFilesArgs(thread)).toEqual({ query: "dem", limit: 8, thread: "t1" });
    const draft = mentionSearchSession(0, "dem", { kind: "cwd", path: "/work/a" });
    expect(mentionFilesArgs(draft)).toEqual({ query: "dem", limit: 8, cwd: "/work/a" });
    const tabsOnly = mentionSearchSession(0, "tab:fixture", { kind: "cwd", path: "/work/a" });
    expect(mentionFilesArgs(tabsOnly)).toEqual({ query: "fixture", limit: 8, cwd: "/work/a" });
    expect(mentionFilesArgs(mentionSearchSession(0, "dem", null))).toBeNull();
  });

  it("opens a session with one tabs read and clears any previous files", () => {
    const base = withFiles();
    const next = beginMentionSearch(base.state, {
      ...base.session,
      key: mentionSessionKey(7, base.session.scope),
      anchor: 7,
    });
    expect(next.tabsRequestId).not.toBeNull();
    expect(next.state.tabs).toEqual({
      requestId: next.tabsRequestId!,
      phase: "loading",
      items: [],
      error: null,
    });
    expect(next.state.files.phase).toBe("idle");
  });

  it("does not restart tabs when the same session begins twice", () => {
    const base = opened();
    const repeat = beginMentionSearch(base.state, base.session);
    expect(repeat.tabsRequestId).toBeNull();
    expect(repeat.state).toBe(base.state);
  });

  it("starts one file search per query and drops the previous query immediately", () => {
    const base = opened();
    const first = updateMentionQuery(base.state, "dem");
    expect(first.filesRequestId).not.toBeNull();
    expect(first.state.files.phase).toBe("loading");
    const repeat = updateMentionQuery(first.state, "dem");
    expect(repeat.filesRequestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    const second = updateMentionQuery(first.state, "demo");
    expect(second.filesRequestId).not.toBeNull();
    expect(second.filesRequestId).not.toBe(first.filesRequestId!);
    expect(second.state.query).toBe("demo");
    expect(second.state.files).toEqual({
      requestId: second.filesRequestId!,
      phase: "loading",
      items: [],
      error: null,
    });
    expect(isMentionFilesCurrent(second.state, first.filesRequestId!)).toBe(false);
  });

  it("drops the file channel for a tabs-only query and starts fresh when it leaves", () => {
    const base = withFiles();
    const ready = mentionFilesDone(base.state, base.filesRequestId, ["demo.txt"]);
    const tabsOnly = updateMentionQuery(ready, "tab:");
    expect(tabsOnly.filesRequestId).toBeNull();
    expect(tabsOnly.state.files.phase).toBe("idle");
    expect(tabsOnly.state.files.items).toEqual([]);
    expect(tabsOnly.state.query).toBe("tab:");
    const back = updateMentionQuery(tabsOnly.state, "demo");
    expect(back.filesRequestId).not.toBeNull();
    expect(back.state.files.phase).toBe("loading");
    expect(back.state.tabs.phase).toBe("loading");
  });

  it("settles only the newest tabs and files request ids", () => {
    const base = opened();
    const firstTabs = base.tabsRequestId;
    const second = beginMentionSearch(base.state, {
      ...base.session,
      key: mentionSessionKey(5, base.session.scope),
      anchor: 5,
    });
    expect(mentionTabsDone(second.state, firstTabs, TABS)).toBe(second.state);
    expect(mentionTabsFailed(second.state, firstTabs, "late")).toBe(second.state);
    const ready = mentionTabsDone(second.state, second.tabsRequestId!, TABS);
    expect(ready.tabs.phase).toBe("ready");
    expect(ready.tabs.items).toEqual(TABS);
    expect(isMentionTabsCurrent(ready, second.tabsRequestId!)).toBe(false);

    const files = updateMentionQuery(ready, "dem");
    const newer = updateMentionQuery(files.state, "demo");
    expect(mentionFilesDone(newer.state, files.filesRequestId!, ["stale.txt"])).toBe(
      newer.state,
    );
    expect(mentionFilesFailed(newer.state, files.filesRequestId!, "late")).toBe(
      newer.state,
    );
    const done = mentionFilesDone(newer.state, newer.filesRequestId!, ["demo.txt"]);
    expect(done.files).toEqual({
      requestId: newer.filesRequestId!,
      phase: "ready",
      items: ["demo.txt"],
      error: null,
    });
  });

  it("ends the spinner and shows Try again on a failed search, then replays only that channel", () => {
    const base = withFiles();
    const tabsReady = mentionTabsDone(base.state, base.tabsRequestId, TABS);
    const failed = mentionFilesFailed(tabsReady, base.filesRequestId, "timeout");
    expect(failed.files.phase).toBe("error");
    expect(failed.files.error).toBe("timeout");
    expect(failed.tabs).toEqual(tabsReady.tabs);
    expect(mentionFilesFailed(failed, base.filesRequestId, "late")).toBe(failed);
    expect(mentionFilesDone(failed, base.filesRequestId, ["late.txt"])).toBe(failed);
    const retry = retryMentionFiles(failed);
    expect(retry.requestId).not.toBeNull();
    expect(retry.state.files.phase).toBe("loading");
    expect(retry.state.files.error).toBeNull();
    expect(retry.state.tabs).toEqual(tabsReady.tabs);

    const filesReady = mentionFilesDone(base.state, base.filesRequestId, ["demo.txt"]);
    const tabsFailed = mentionTabsFailed(filesReady, base.tabsRequestId, "no tabs");
    expect(tabsFailed.tabs.phase).toBe("error");
    expect(tabsFailed.files).toEqual(filesReady.files);
    const retryTabs = retryMentionTabs(tabsFailed);
    expect(retryTabs.requestId).not.toBeNull();
    expect(retryTabs.state.tabs.phase).toBe("loading");
    expect(retryTabs.state.tabs.error).toBeNull();
    expect(retryTabs.state.files).toEqual(filesReady.files);
  });

  it("clears channels on reset without rewinding the request id counter", () => {
    const base = withFiles();
    const reset = resetMentionSearch(base.state);
    expect(reset.key).toBeNull();
    expect(reset.tabs.phase).toBe("idle");
    expect(reset.files.phase).toBe("idle");
    expect(reset.seq).toBe(base.state.seq);
    expect(mentionTabsDone(reset, base.tabsRequestId, TABS)).toBe(reset);
    expect(mentionFilesDone(reset, base.filesRequestId, ["demo.txt"])).toBe(reset);
    const next = beginMentionSearch(reset, {
      ...base.session,
      key: mentionSessionKey(1, base.session.scope),
      anchor: 1,
    });
    expect(next.tabsRequestId!).toBeGreaterThan(base.state.seq);
  });

  it("shows loading instead of no matches until both channels settle", () => {
    const session = mentionSearchSession(0, "dem", { kind: "cwd", path: "/work/a" });
    const beforeBegin = mentionSearchView(INITIAL_MENTION_SEARCH, session);
    expect(beforeBegin.tabsBusy).toBe(true);
    expect(beforeBegin.filesBusy).toBe(true);
    expect(beforeBegin.emptyText).toBeNull();
  });

  it("filters tabs synchronously while a new file query is still loading", () => {
    const base = withFiles("exam");
    const tabsReady = mentionTabsDone(base.state, base.tabsRequestId, TABS);
    const filesReady = mentionFilesDone(tabsReady, base.filesRequestId, ["example.txt"]);
    const view = mentionSearchView(filesReady, base.session);
    expect(view.tabs.map((entry) => entry.id)).toEqual([1]);
    expect(view.files).toEqual(["example.txt"]);
    expect(view.tabsBusy).toBe(false);
    expect(view.filesBusy).toBe(false);

    const nextSession = { ...base.session, query: "bat" };
    const staleQuery = mentionSearchView(filesReady, nextSession);
    expect(staleQuery.tabs.map((entry) => entry.id)).toEqual([2]);
    expect(staleQuery.files).toEqual([]);
    expect(staleQuery.filesBusy).toBe(true);
    expect(staleQuery.emptyText).toBeNull();
  });

  it("filters tabs-only mentions without searching files", () => {
    const base = opened("tab:", mentionSearchScope(null, "/work/a"));
    const tabsReady = mentionTabsDone(base.state, base.tabsRequestId, TABS);
    const view = mentionSearchView(tabsReady, base.session);
    expect(view.filesEnabled).toBe(false);
    expect(view.filesBusy).toBe(false);
    expect(view.tabs.map((entry) => entry.id)).toEqual([2, 1]);
    expect(view.emptyText).toBeNull();

    const noMatch = mentionSearchView(tabsReady, { ...base.session, query: "tab:zzz" });
    expect(noMatch.tabs).toEqual([]);
    expect(noMatch.emptyText).toBe("No matching tabs");
  });

  it("uses the thread or draft cwd only, showing no file channel without a scope", () => {
    const draft = withFiles("dem", { kind: "cwd", path: "/work/a" });
    expect(draft.state.scope).toEqual({ kind: "cwd", path: "/work/a" });

    const noScope = mentionSearchSession(0, "dem", null);
    const begun = beginMentionSearch(INITIAL_MENTION_SEARCH, noScope);
    const updated = updateMentionQuery(begun.state, "dem");
    expect(updated.filesRequestId).toBeNull();
    const tabsReady = mentionTabsDone(begun.state, begun.tabsRequestId!, []);
    const view = mentionSearchView(tabsReady, noScope);
    expect(view.filesEnabled).toBe(false);
    expect(view.filesBusy).toBe(false);
    expect(view.emptyText).toBe("No matching tabs");
  });

  it("keeps the tabs error retryable while file results still render", () => {
    const base = withFiles("dem");
    const filesReady = mentionFilesDone(base.state, base.filesRequestId, ["demo.txt"]);
    const tabsFailed = mentionTabsFailed(filesReady, base.tabsRequestId, "Could not read browser tabs.");
    const view = mentionSearchView(tabsFailed, base.session);
    expect(view.tabsError).toBe("Could not read browser tabs.");
    expect(view.tabsBusy).toBe(false);
    expect(view.files).toEqual(["demo.txt"]);
    expect(view.emptyText).toBeNull();
    expect(retryMentionTabs(tabsFailed).requestId).not.toBeNull();
  });
});
