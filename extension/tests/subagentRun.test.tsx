import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { Message, Subagent } from "../src/workspace/catalog";
import { SubagentRun } from "../src/workspace/SubagentRun";
import {
  mergeTranscriptRuns,
  subagentRunDuration,
  subagentRunName,
  subagentRunRowTime,
  subagentRunStateWord,
  subagentRunSummary,
  turnSubagentRuns,
} from "../src/workspace/subagentRunModel";
import { subagentDockRow } from "../src/workspace/workerDockModel";

const NOW = Date.parse("2026-12-25T12:01:00.000Z");

function subagent(overrides: Partial<Subagent> = {}): Subagent {
  return {
    thread_id: "thread-1",
    thread_title: "Browser thread",
    turn: 1,
    provider: "codex",
    name: "Explore",
    detail: "read the parser",
    effort: "high",
    status: "running",
    started_at: "2026-12-25T12:00:00.000Z",
    finished_at: null,
    ...overrides,
  };
}

function message(
  id: number,
  turn: number,
  role: Message["role"],
  text = `${role} ${id}`,
): Message {
  return {
    id,
    turn,
    role,
    provider: "codex",
    model: "gpt-6.2-sol",
    text,
    created_at: `2026-12-25T12:00:0${id}.000Z`,
  };
}

describe("inline subagent run grouping", () => {
  test("scopes to the thread, groups by turn, and orders children by start", () => {
    const runs = turnSubagentRuns(
      [
        subagent({ turn: 2, name: "late", started_at: "2026-12-25T12:00:10.000Z" }),
        subagent({ turn: 1, name: "first" }),
        subagent({ turn: 2, name: "early", started_at: "2026-12-25T11:59:00.000Z" }),
        subagent({ turn: 1, thread_id: "thread-2", name: "other" }),
      ],
      "thread-1",
    );
    expect(runs.map((run) => run.turn)).toEqual([1, 2]);
    expect(runs[0]?.rows.map((row) => row.title)).toEqual(["first"]);
    expect(runs[1]?.rows.map((row) => row.title)).toEqual(["early", "late"]);
    expect(turnSubagentRuns([subagent()], "thread-2")).toEqual([]);
  });

  test("puts rows with an unreadable start last", () => {
    const runs = turnSubagentRuns(
      [
        subagent({ name: "missing", started_at: "not a date" }),
        subagent({ name: "timed", started_at: "2026-12-25T12:00:10.000Z" }),
      ],
      "thread-1",
    );
    expect(runs[0]?.rows.map((row) => row.title)).toEqual(["timed", "missing"]);
  });
});

describe("inline subagent run summary", () => {
  test("reads a working fan-out and reports an early failure beside it", () => {
    const rows = [
      subagentDockRow(
        subagent({
          turn: 3,
          name: "Explore",
          status: "running",
          started_at: "2026-12-25T12:00:00.000Z",
        }),
      ),
      subagentDockRow(
        subagent({
          turn: 3,
          name: "Verify",
          status: "failed",
          started_at: "2026-12-25T12:00:10.000Z",
          finished_at: "2026-12-25T12:00:20.000Z",
        }),
      ),
    ];
    const summary = subagentRunSummary(rows, NOW);
    expect(summary.headline).toBe("Kicked off 2 subagents");
    expect(summary.verdict).toBe("1 working");
    expect(summary.verdictState).toBe("running");
    expect(summary.alert).toBe("1 failed");
    expect(summary.alertState).toBe("failed");
    expect(summary.glyph).toBe("running");
    expect(summary.durationSeconds).toBe(60);
  });

  test("settles to Ran with the worst outcome winning", () => {
    const done = subagentDockRow(
      subagent({
        status: "done",
        finished_at: "2026-12-25T12:00:10.000Z",
      }),
    );
    const stopped = subagentDockRow(
      subagent({
        name: "Stopped",
        status: "interrupted",
        started_at: "2026-12-25T12:00:05.000Z",
        finished_at: "2026-12-25T12:00:15.000Z",
      }),
    );
    const failed = subagentDockRow(
      subagent({
        name: "Failed",
        status: "failed",
        started_at: "2026-12-25T12:00:08.000Z",
        finished_at: "2026-12-25T12:00:12.000Z",
      }),
    );
    const summary = subagentRunSummary([done, stopped, failed], NOW);
    expect(summary.headline).toBe("Ran 3 subagents");
    expect(summary.verdict).toBe("1 failed");
    expect(summary.verdictState).toBe("failed");
    expect(summary.alert).toBeNull();
    expect(summary.glyph).toBe("failed");
    expect(summary.durationSeconds).toBe(15);
  });

  test("settles all-completed to completed and counts unavailable states", () => {
    const completed = subagentRunSummary(
      [
        subagentDockRow(
          subagent({
            status: "done",
            finished_at: "2026-12-25T12:00:10.000Z",
          }),
        ),
        subagentDockRow(
          subagent({
            name: "Second",
            status: "completed",
            finished_at: "2026-12-25T12:00:12.000Z",
          }),
        ),
      ],
      NOW,
    );
    expect(completed.headline).toBe("Ran 2 subagents");
    expect(completed.verdict).toBe("completed");
    expect(completed.verdictState).toBe("done");
    expect(completed.glyph).toBe("done");

    const unavailable = subagentRunSummary(
      [
        subagentDockRow(subagent({ status: "unknown" })),
        subagentDockRow(subagent({ name: "Lost", status: "unknown" })),
      ],
      NOW,
    );
    expect(unavailable.verdict).toBe("2 with status unavailable");
    expect(unavailable.verdictState).toBe("unexpected");
    expect(unavailable.glyph).toBe("failed");
  });
});

describe("inline subagent run timing", () => {
  test("counts overlapping child time once while a child still works", () => {
    const rows = [
      subagentDockRow(
        subagent({
          started_at: "2026-12-25T12:00:00.000Z",
          finished_at: "2026-12-25T12:00:20.000Z",
          status: "done",
        }),
      ),
      subagentDockRow(
        subagent({
          name: "Second",
          started_at: "2026-12-25T12:00:10.000Z",
          status: "running",
        }),
      ),
    ];
    expect(subagentRunDuration(rows, NOW)).toBe(60);
  });

  test("returns no group time when any child lacks its boundary stamp", () => {
    expect(
      subagentRunDuration(
        [subagentDockRow(subagent({ started_at: "not a date" }))],
        NOW,
      ),
    ).toBeNull();
    expect(
      subagentRunDuration(
        [
          subagentDockRow(
            subagent({ status: "done", finished_at: null }),
          ),
        ],
        NOW,
      ),
    ).toBeNull();
    expect(subagentRunDuration([], NOW)).toBeNull();
  });

  test("formats a running row to now and a settled row to its finish", () => {
    const running = subagentDockRow(subagent({ started_at: "2026-12-25T12:00:00.000Z" }));
    expect(subagentRunRowTime(running, NOW)).toBe("1m 0s");

    const done = subagentDockRow(
      subagent({
        status: "done",
        started_at: "2026-12-25T12:00:00.000Z",
        finished_at: "2026-12-25T12:00:30.000Z",
      }),
    );
    expect(subagentRunRowTime(done, NOW)).toBe("30s");
    expect(subagentRunRowTime(subagentDockRow(subagent({ started_at: "" })), NOW)).toBeNull();
    expect(
      subagentRunRowTime(
        subagentDockRow(
          subagent({
            status: "done",
            started_at: "2026-12-25T12:00:00.000Z",
            finished_at: "not a date",
          }),
        ),
        NOW,
      ),
    ).toBeNull();
  });
});

describe("inline subagent row words", () => {
  test("strips the placeholder kind and keeps a real name", () => {
    expect(subagentRunName("Explore")).toEqual({ kind: null, name: "Explore" });
    expect(subagentRunName("Subagent 2")).toEqual({ kind: "Subagent", name: "2" });
    expect(subagentRunName("subagent")).toEqual({ kind: "Subagent", name: null });
    expect(subagentRunName("   ")).toEqual({ kind: "Subagent", name: null });
  });

  test("shows state words except for a completed row", () => {
    expect(subagentRunStateWord(subagentDockRow(subagent({ status: "running" })))).toBe("Working");
    expect(subagentRunStateWord(subagentDockRow(subagent({ status: "failed" })))).toBe("Failed");
    expect(subagentRunStateWord(subagentDockRow(subagent({ status: "interrupted" })))).toBe(
      "Stopped",
    );
    expect(subagentRunStateWord(subagentDockRow(subagent({ status: "unknown" })))).toBe(
      "Status unavailable",
    );
    expect(subagentRunStateWord(subagentDockRow(subagent({ status: "done" })))).toBeNull();
  });
});

describe("merging inline runs into the transcript", () => {
  const run = (turn: number, name = "Explore") => ({
    turn,
    rows: [subagentDockRow(subagent({ turn, name }))],
  });

  test("places a run after the turn prompt and before its reply", () => {
    const items = mergeTranscriptRuns(
      [message(1, 1, "user"), message(2, 1, "assistant")],
      [run(1)],
    );
    expect(items.map((item) => item.kind === "message" ? `m${item.message.id}` : `r${item.run.turn}`)).toEqual([
      "m1",
      "r1",
      "m2",
    ]);
  });

  test("places a run before the first row when the turn has no prompt", () => {
    const items = mergeTranscriptRuns(
      [message(1, 1, "assistant"), message(2, 1, "tool")],
      [run(1)],
    );
    expect(items.map((item) => item.kind === "message" ? `m${item.message.id}` : `r${item.run.turn}`)).toEqual([
      "r1",
      "m1",
      "m2",
    ]);
  });

  test("appends a run with no transcript rows and skips empty runs", () => {
    const items = mergeTranscriptRuns(
      [message(1, 1, "user")],
      [run(2), { turn: 3, rows: [] }],
    );
    expect(items.map((item) => item.kind === "message" ? `m${item.message.id}` : `r${item.run.turn}`)).toEqual([
      "m1",
      "r2",
    ]);
  });
});

describe("inline subagent run markup", () => {
  test("draws a lone row as its own disclosure", () => {
    const markup = renderToStaticMarkup(
      <SubagentRun
        run={{ turn: 1, rows: [subagentDockRow(subagent())] }}
        nowMs={NOW}
        selectedKey={null}
        onOpen={() => {}}
      />,
    );
    expect(markup).toContain("data-subagent-run");
    expect(markup).toContain("Subagent");
    expect(markup).toContain("Explore");
    expect(markup).toContain("Working");
    expect(markup).toContain('aria-expanded="false"');
    expect(markup).not.toContain("data-subagent-run-children");
  });

  test("keeps a group closed until opened and shows its early failure", () => {
    const markup = renderToStaticMarkup(
      <SubagentRun
        run={{
          turn: 1,
          rows: [
            subagentDockRow(subagent()),
            subagentDockRow(
              subagent({
                name: "Verify",
                status: "failed",
                finished_at: "2026-12-25T12:00:20.000Z",
              }),
            ),
          ],
        }}
        nowMs={NOW}
        selectedKey={null}
        onOpen={() => {}}
      />,
    );
    expect(markup).toContain("Kicked off 2 subagents");
    expect(markup).toContain("1 working");
    expect(markup).toContain("+1 failed");
    expect(markup).toContain('aria-expanded="false"');
    expect(markup).not.toContain("data-subagent-run-children");
  });
});
