import { describe, expect, test } from "bun:test";
import type { Subagent } from "../src/workspace/catalog";
import {
  latestTurnSubagents,
  mergeSubagentRoster,
  subagentDockRow,
  subagentKey,
  workerDockPillLabel,
  workerDockRowDetail,
  workerDockRowTime,
  workerDockState,
  workerDockSummary,
} from "../src/workspace/workerDockModel";

const NOW = Date.parse("2026-12-25T12:01:00.000Z");

function subagent(overrides: Partial<Subagent> = {}): Subagent {
  return {
    thread_id: "thread-1",
    thread_title: "Browser thread",
    turn: 1,
    provider: "codex",
    name: "Explore",
    detail: "parser",
    effort: "medium",
    status: "running",
    started_at: "2026-12-25T12:00:00.000Z",
    finished_at: null,
    ...overrides,
  };
}

describe("worker dock state mapping", () => {
  test("maps provider statuses to the dock's attention states", () => {
    expect(workerDockState("running")).toBe("running");
    expect(workerDockState("done")).toBe("done");
    expect(workerDockState("completed")).toBe("done");
    expect(workerDockState("failed")).toBe("failed");
    expect(workerDockState("ERROR")).toBe("failed");
    expect(workerDockState("unknown")).toBe("unexpected");
    expect(workerDockState("interrupted")).toBe("stopped");
    expect(workerDockState("stopped")).toBe("stopped");
  });

  test("builds a row with a stable key, facts, and time stamps", () => {
    const live = subagent();
    const row = subagentDockRow(live);
    expect(row.key).toBe(subagentKey(live));
    expect(row.state).toBe("running");
    expect(row.stateLabel).toBe("Running");
    expect(row.glyph).toBe("running");
    expect(row.title).toBe("Explore");
    expect(row.facts).toBe("codex · medium effort");
    expect(row.startedAt).toBe(Date.parse(live.started_at));
    expect(workerDockRowDetail(row)).toBe("parser · codex · medium effort");
    expect(workerDockRowTime(row, NOW)).toBe("1m 0s");

    const settled = subagentDockRow(
      subagent({
        status: "done",
        detail: "found the parser",
        finished_at: "2026-12-25T12:00:30.000Z",
      }),
    );
    expect(settled.state).toBe("done");
    expect(settled.glyph).toBe("done");
    expect(workerDockRowDetail(settled)).toBe(
      "Done · found the parser · codex · medium effort",
    );
    expect(workerDockRowTime(settled, NOW)).toBe("now");
    expect(
      workerDockRowTime(
        settled,
        Date.parse("2026-12-25T12:05:30.000Z"),
      ),
    ).toBe("5m");
  });

  test("falls back for a missing name, detail, provider, or stamp", () => {
    const row = subagentDockRow(
      subagent({
        name: "  ",
        detail: null,
        effort: null,
        provider: "",
        started_at: "not a date",
      }),
    );
    expect(row.title).toBe("Subagent");
    expect(row.facts).toBe("");
    expect(row.detail).toBeNull();
    expect(row.startedAt).toBeNull();
    expect(row.changedAt).toBeNull();
    expect(workerDockRowDetail(row)).toBe("");
    expect(workerDockRowTime(row, NOW)).toBe("");
  });
});

describe("worker dock scoping and ordering", () => {
  test("keeps the current thread's latest turn, attention first", () => {
    const rows = latestTurnSubagents(
      [
        subagent({ turn: 1, name: "older turn", status: "running" }),
        subagent({
          turn: 2,
          name: "Done",
          status: "done",
          started_at: "2026-12-25T11:59:00.000Z",
          finished_at: "2026-12-25T11:59:10.000Z",
        }),
        subagent({
          turn: 2,
          name: "Running",
          status: "running",
          started_at: "2026-12-25T11:59:20.000Z",
        }),
        subagent({
          turn: 2,
          name: "Failed",
          status: "failed",
          started_at: "2026-12-25T11:59:30.000Z",
          finished_at: "2026-12-25T11:59:40.000Z",
        }),
        subagent({
          turn: 2,
          name: "Other thread",
          thread_id: "thread-2",
          status: "failed",
        }),
      ],
      "thread-1",
    );
    expect(rows.map((row) => row.title)).toEqual(["Failed", "Running", "Done"]);
    expect(rows.every((row) => row.subagent.thread_id === "thread-1")).toBe(true);
    expect(rows.every((row) => row.subagent.turn === 2)).toBe(true);
  });

  test("puts recently changed rows first inside a tier", () => {
    const rows = latestTurnSubagents(
      [
        subagent({
          name: "old run",
          status: "running",
          started_at: "2026-12-25T11:00:00.000Z",
        }),
        subagent({
          name: "new run",
          status: "running",
          started_at: "2026-12-25T11:30:00.000Z",
        }),
      ],
      "thread-1",
    );
    expect(rows.map((row) => row.title)).toEqual(["new run", "old run"]);
  });

  test("returns no rows for another thread", () => {
    expect(latestTurnSubagents([subagent()], "thread-2")).toEqual([]);
    expect(latestTurnSubagents([], "thread-1")).toEqual([]);
  });
});

describe("worker dock summary", () => {
  test("counts running rows without settled rows diluting the chip", () => {
    const rows = latestTurnSubagents(
      [
        subagent({ name: "one", status: "running" }),
        subagent({
          name: "two",
          status: "done",
          finished_at: "2026-12-25T12:00:05.000Z",
        }),
      ],
      "thread-1",
    );
    const summary = workerDockSummary(rows);
    expect(summary.label).toBe("1 running");
    expect(summary.spoken).toBe("1 running · 1 settled");
    expect(summary.topGlyph).toBe("running");
    expect(summary.latestTitle).toBe("one");
    expect(workerDockPillLabel(summary)).toBe("1 running. 1 settled. Latest: one");
  });

  test("leads with failures when a roster is mixed", () => {
    const rows = latestTurnSubagents(
      [
        subagent({ name: "bad", status: "failed" }),
        subagent({ name: "live", status: "running" }),
      ],
      "thread-1",
    );
    expect(workerDockSummary(rows).label).toBe("1 failed · 2 subagents");
    const allFailed = latestTurnSubagents(
      [
        subagent({ name: "one", status: "failed" }),
        subagent({ name: "two", status: "unknown" }),
      ],
      "thread-1",
    );
    const summary = workerDockSummary(allFailed);
    expect(summary.label).toBe("2 failed");
    expect(summary.topGlyph).toBe("failed");
    expect(workerDockPillLabel(summary)).toBe("2 failed. Latest: one");
  });

  test("keeps a settled row settled when a stale running read lands", () => {
    const settled = subagent({
      status: "done",
      detail: "found the parser",
      finished_at: "2026-12-25T12:00:30.000Z",
    });
    const stale = subagent({ status: "running" });
    expect(mergeSubagentRoster([settled], [stale])).toEqual([settled]);
    expect(mergeSubagentRoster([settled], [settled])).toEqual([settled]);

    const nextRun = subagent({
      status: "running",
      started_at: "2026-12-25T12:00:45.000Z",
    });
    expect(mergeSubagentRoster([settled], [nextRun])).toEqual([nextRun]);

    const fresh = subagent({ name: "Verify", status: "running" });
    expect(mergeSubagentRoster([settled], [stale, fresh])).toEqual([
      settled,
      fresh,
    ]);
    expect(mergeSubagentRoster([], [stale])).toEqual([stale]);
  });

  test("reads settled rosters as subagents and empty rosters as blank", () => {
    const settled = latestTurnSubagents(
      [
        subagent({ name: "only", status: "done" }),
        subagent({ name: "stopped", status: "interrupted" }),
      ],
      "thread-1",
    );
    const summary = workerDockSummary(settled);
    expect(summary.label).toBe("2 subagents");
    expect(summary.topGlyph).toBe("queued");
    expect(workerDockPillLabel(summary)).toBe(
      "2 subagents. 2 settled. Latest: stopped",
    );
    const empty = workerDockSummary([]);
    expect(empty.label).toBe("");
    expect(empty.spoken).toBe("");
    expect(workerDockPillLabel(empty)).toBe("");
  });
});
