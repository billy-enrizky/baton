import { describe, expect, it } from "bun:test";
import type { LocalImportReport } from "../src/workspace/catalog";
import {
  INITIAL_LOCAL_IMPORT_SCAN,
  beginLocalImportScan,
  clearLocalImportScanFailure,
  isLocalImportScanCurrent,
  localImportScanDone,
  localImportScanFailed,
  localImportScanView,
  mergeLocalImportReport,
  requestLocalImportScan,
  type LocalImportScanState,
} from "../src/workspace/localImportRefresh";

function report(overrides: Partial<LocalImportReport> = {}): LocalImportReport {
  return {
    sessions_found: 0,
    sessions_imported: 0,
    sessions_already_present: 0,
    sessions_failed: [],
    threads: [],
    mcp_servers_found: 0,
    mcp_servers: [],
    mcp_adopted: [],
    mcp_skipped: [],
    mcp_error: null,
    skills_found: 0,
    skills: [],
    settings: [],
    diagnostics: [],
    ...overrides,
  };
}

describe("local import scan model", () => {
  it("starts idle with no spinner, error, or retry", () => {
    expect(localImportScanView(INITIAL_LOCAL_IMPORT_SCAN)).toEqual({
      busy: false,
      error: null,
      retryCwd: null,
    });
  });

  it("starts one scan, trims the cwd, and clears the previous failure", () => {
    const failed = localImportScanFailed(
      beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a").state,
      1,
      "timeout",
    );
    expect(localImportScanView(failed).error).toBe("timeout");
    const retry = beginLocalImportScan(failed, "  /work/b  ");
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(localImportScanView(retry.state)).toEqual({
      busy: true,
      error: null,
      retryCwd: null,
    });
    expect(retry.state.pending).toEqual({ requestId: 2, cwd: "/work/b" });
  });

  it("keeps an empty scan cwd for a boot scan", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "   ");
    expect(first.state.pending).toEqual({ requestId: 1, cwd: "" });
  });

  it("drops a repeat scan while one is in flight", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const repeat = beginLocalImportScan(first.state, "/work/b");
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(first.state.pending?.cwd).toBe("/work/a");
  });

  it("starts a background rescan at once when no scan is in flight", () => {
    const decision = requestLocalImportScan(
      INITIAL_LOCAL_IMPORT_SCAN,
      "/work/a",
      true,
    );
    expect(decision.kind).toBe("start");
    if (decision.kind !== "start") throw new Error("expected start");
    expect(decision.requestId).toBe(1);
    expect(decision.state.pending).toEqual({ requestId: 1, cwd: "/work/a" });
  });

  it("drops a plain repeat scan while one is in flight", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const decision = requestLocalImportScan(first.state, "/work/b", false);
    expect(decision.kind).toBe("drop");
  });

  it("waits for the scan in flight before a background rescan starts", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    expect(requestLocalImportScan(first.state, "/work/b", true).kind).toBe(
      "wait",
    );
    const idle = localImportScanDone(first.state, first.requestId!);
    const started = requestLocalImportScan(idle, "/work/b", true);
    expect(started.kind).toBe("start");
    if (started.kind !== "start") throw new Error("expected start");
    expect(started.requestId).toBe(2);
    expect(started.state.pending).toEqual({ requestId: 2, cwd: "/work/b" });
  });

  it("waits for a failed scan to settle before a background rescan starts", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const failed = localImportScanFailed(
      first.state,
      first.requestId!,
      "timeout",
    );
    const started = requestLocalImportScan(failed, "", true);
    expect(started.kind).toBe("start");
    if (started.kind !== "start") throw new Error("expected start");
    expect(started.requestId).toBe(2);
    expect(started.state.pending).toEqual({ requestId: 2, cwd: "" });
    expect(localImportScanView(started.state)).toEqual({
      busy: true,
      error: null,
      retryCwd: null,
    });
  });

  it("settles a scan only for its own request id", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    expect(isLocalImportScanCurrent(first.state, first.requestId!)).toBe(true);
    expect(isLocalImportScanCurrent(first.state, first.requestId! + 1)).toBe(false);
    expect(isLocalImportScanCurrent(INITIAL_LOCAL_IMPORT_SCAN, 1)).toBe(false);
  });

  it("clears the spinner on success and shows no failure", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const done = localImportScanDone(first.state, first.requestId!);
    expect(localImportScanView(done)).toEqual({
      busy: false,
      error: null,
      retryCwd: null,
    });
    expect(done.seq).toBe(first.requestId!);
  });

  it("clears the spinner on failure and keeps the cwd for Try again", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const failed = localImportScanFailed(first.state, first.requestId!, "timeout");
    expect(localImportScanView(failed)).toEqual({
      busy: false,
      error: "timeout",
      retryCwd: "/work/a",
    });
    expect(failed.failure).toEqual({ message: "timeout", cwd: "/work/a" });
  });

  it("keeps an empty cwd retryable after a failed boot scan", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "");
    const failed = localImportScanFailed(first.state, first.requestId!, "timeout");
    const view = localImportScanView(failed);
    expect(view.retryCwd).toBe("");
    const retry = beginLocalImportScan(failed, view.retryCwd!);
    expect(retry.state.pending).toEqual({ requestId: 2, cwd: "" });
  });

  it("drops a stale success without clearing a newer pending scan", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const failed = localImportScanFailed(first.state, first.requestId!, "timeout");
    const second = beginLocalImportScan(failed, "/work/b");
    const stale = localImportScanDone(second.state, first.requestId!);
    expect(stale).toBe(second.state);
    expect(isLocalImportScanCurrent(stale, second.requestId!)).toBe(true);
    expect(localImportScanView(stale).busy).toBe(true);
  });

  it("drops a stale failure without setting an error on a newer scan", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const failed = localImportScanFailed(first.state, first.requestId!, "timeout");
    const second = beginLocalImportScan(failed, "/work/b");
    const stale = localImportScanFailed(second.state, first.requestId!, "stale timeout");
    expect(stale).toBe(second.state);
    expect(localImportScanView(stale).error).toBeNull();
    expect(localImportScanView(stale).busy).toBe(true);
  });

  it("clears only the failure on a cwd change and leaves a scan in flight", () => {
    const first = beginLocalImportScan(INITIAL_LOCAL_IMPORT_SCAN, "/work/a");
    const failed = localImportScanFailed(first.state, first.requestId!, "timeout");
    const cleared = clearLocalImportScanFailure(failed);
    expect(localImportScanView(cleared)).toEqual({
      busy: false,
      error: null,
      retryCwd: null,
    });
    expect(cleared.seq).toBe(failed.seq);
    expect(clearLocalImportScanFailure(cleared)).toBe(cleared);

    const scanning = beginLocalImportScan(failed, "/work/b").state;
    expect(clearLocalImportScanFailure(scanning)).toBe(scanning);
    expect(localImportScanView(clearLocalImportScanFailure(scanning)).busy).toBe(true);
  });

  it("ignores replies for a request that never started", () => {
    expect(localImportScanDone(INITIAL_LOCAL_IMPORT_SCAN, 1)).toBe(
      INITIAL_LOCAL_IMPORT_SCAN,
    );
    expect(localImportScanFailed(INITIAL_LOCAL_IMPORT_SCAN, 1, "late")).toBe(
      INITIAL_LOCAL_IMPORT_SCAN,
    );
  });

  it("holds the model invariants across scans, replies, failures, retries, and cwd clears", () => {
    let state: LocalImportScanState = INITIAL_LOCAL_IMPORT_SCAN;
    const assertView = () => {
      const view = localImportScanView(state);
      if (view.busy) expect(state.pending).not.toBeNull();
      else expect(state.pending).toBeNull();
      if (view.error !== null) {
        expect(state.failure?.message).toBe(view.error);
        expect(view.retryCwd).toBe(state.failure?.cwd ?? null);
      } else {
        expect(view.retryCwd).toBeNull();
      }
    };

    const first = beginLocalImportScan(state, "/work/a");
    state = first.state;
    assertView();
    const repeat = beginLocalImportScan(state, "/work/b");
    expect(repeat.started).toBe(false);
    assertView();
    state = localImportScanFailed(state, first.requestId!, "timeout");
    assertView();
    const retry = beginLocalImportScan(state, localImportScanView(state).retryCwd!);
    state = retry.state;
    assertView();
    expect(retry.state.pending?.cwd).toBe("/work/a");
    expect(localImportScanDone(state, retry.requestId! + 1)).toBe(state);
    state = localImportScanDone(state, retry.requestId!);
    assertView();
    expect(localImportScanView(state)).toEqual({
      busy: false,
      error: null,
      retryCwd: null,
    });
    const second = beginLocalImportScan(state, "/work/b");
    state = clearLocalImportScanFailure(second.state);
    assertView();
    state = localImportScanFailed(state, second.requestId!, "again");
    assertView();
    state = clearLocalImportScanFailure(state);
    assertView();
    expect(localImportScanView(state)).toEqual({
      busy: false,
      error: null,
      retryCwd: null,
    });
  });
});

describe("local import report merge", () => {
  it("takes the first report as the accumulator", () => {
    const first = report({ sessions_found: 2, sessions_imported: 1 });
    expect(mergeLocalImportReport(null, first)).toBe(first);
  });

  it("adds session counts, concatenates failures, and dedupes threads by id", () => {
    const current = report({
      sessions_found: 3,
      sessions_imported: 2,
      sessions_failed: [{ provider: "claude", session: "a", error: "bad json" }],
      threads: [
        { id: "t1", provider: "claude", title: "Old title" },
        { id: "t2", provider: "codex", title: "Second" },
      ],
    });
    const next = report({
      sessions_found: 2,
      sessions_imported: 1,
      sessions_failed: [{ provider: "codex", session: "b", error: "missing" }],
      threads: [
        { id: "t2", provider: "codex", title: "Second updated" },
        { id: "t3", provider: "cursor", title: "Third" },
      ],
    });
    const merged = mergeLocalImportReport(current, next);
    expect(merged.sessions_found).toBe(5);
    expect(merged.sessions_imported).toBe(3);
    expect(merged.sessions_failed).toEqual([
      { provider: "claude", session: "a", error: "bad json" },
      { provider: "codex", session: "b", error: "missing" },
    ]);
    expect(merged.threads).toEqual([
      { id: "t1", provider: "claude", title: "Old title" },
      { id: "t2", provider: "codex", title: "Second updated" },
      { id: "t3", provider: "cursor", title: "Third" },
    ]);
  });

  it("caps the merged thread list at 200", () => {
    const current = report({
      threads: Array.from({ length: 150 }, (_, index) => ({
        id: `a${index}`,
        provider: "claude",
        title: `Thread ${index}`,
      })),
    });
    const next = report({
      threads: Array.from({ length: 100 }, (_, index) => ({
        id: `b${index}`,
        provider: "codex",
        title: `Thread ${index}`,
      })),
    });
    const merged = mergeLocalImportReport(current, next);
    expect(merged.threads).toHaveLength(200);
    expect(merged.threads[0]?.id).toBe("a0");
    expect(merged.threads[199]?.id).toBe("b49");
  });

  it("takes skills, MCP servers, settings, and diagnostics from the newest scan", () => {
    const current = report({
      mcp_servers_found: 1,
      mcp_servers: ["old-mcp"],
      skills_found: 1,
      skills: [
        { name: "old-skill", source: "claude", path: "/old/path", description: null },
      ],
      settings: [
        {
          provider: "claude",
          supported: true,
          configured: true,
          model: null,
          auth_mode: null,
          permission_mode: null,
          api_key_present: false,
        },
      ],
      diagnostics: [{ source: "codex", path: "/old/config.toml", error: "bad" }],
    });
    const next = report({
      mcp_servers_found: 2,
      mcp_servers: ["new-a", "new-b"],
      skills_found: 0,
      skills: [],
      settings: [],
      diagnostics: [{ source: "claude", path: "/new/.claude.json", error: "newer" }],
    });
    const merged = mergeLocalImportReport(current, next);
    expect(merged.mcp_servers_found).toBe(2);
    expect(merged.mcp_servers).toEqual(["new-a", "new-b"]);
    expect(merged.skills).toEqual([]);
    expect(merged.settings).toEqual([]);
    expect(merged.diagnostics).toEqual([
      { source: "claude", path: "/new/.claude.json", error: "newer" },
    ]);
  });
});
