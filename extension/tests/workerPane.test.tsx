import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { Message, OrchestrationTask } from "../src/workspace/catalog";
import { WorkerPane } from "../src/workspace/WorkerPane";
import {
  formatWorkerCountdown,
  workerActivityIsDuplicate,
  workerActivityLine,
  workerElapsed,
  workerFollowUpControl,
  workerLifetimeState,
  workerPaneGlyph,
  workerPaneState,
  workerPaneStateWord,
  workerPaneTasks,
  workerPromptText,
  workerResult,
  workerResultIsDuplicate,
  workerStatusLine,
  workerTaskTitle,
} from "../src/workspace/workerPaneModel";

const NOW = Date.parse("2026-12-25T12:00:44.000Z");

function task(overrides: Partial<OrchestrationTask> = {}): OrchestrationTask {
  return {
    id: "task-tax-rules",
    title: "tax-rules",
    provider: "codex",
    model: "gpt-6.2-sol",
    status: "running",
    thread_id: "thread-tax",
    worktree_path: "/tmp/eu-promo-checkout",
    branch: "fix/eu-promo-checkout",
    prompt: "Make EU promo codes apply after regional VAT in src/checkout/tax.ts",
    text: null,
    error: null,
    reasoning_effort: "high",
    created_at: "2026-12-25T12:00:00.000Z",
    finished_at: null,
    ...overrides,
  };
}

function message(
  id: number,
  role: string,
  text: string,
): Message {
  return {
    id,
    turn: 1,
    role,
    provider: "codex",
    model: "gpt-6.2-sol",
    text,
    created_at: `2026-12-25T12:00:0${id}.000Z`,
  };
}

describe("worker pane state", () => {
  test("maps host task statuses to the pane ladder", () => {
    expect(workerPaneState("queued")).toBe("queued");
    expect(workerPaneState("running")).toBe("running");
    expect(workerPaneState("completed")).toBe("done");
    expect(workerPaneState("failed")).toBe("failed");
    expect(workerPaneState("cancelled")).toBe("cancelled");
    expect(workerPaneState("needs_input")).toBe("needs_input");
    expect(workerPaneState("something-new")).toBe("done");
  });

  test("names the state and picks the shared glyph", () => {
    expect(workerPaneStateWord("running")).toBe("Working");
    expect(workerPaneStateWord("done")).toBe("Done");
    expect(workerPaneStateWord("failed")).toBe("Failed");
    expect(workerPaneStateWord("cancelled")).toBe("Cancelled");
    expect(workerPaneStateWord("needs_input")).toBe("Needs you");
    expect(workerPaneStateWord("queued")).toBe("Queued");
    expect(workerPaneGlyph("running")).toBe("running");
    expect(workerPaneGlyph("done")).toBe("done");
    expect(workerPaneGlyph("failed")).toBe("failed");
    expect(workerPaneGlyph("queued")).toBe("queued");
    expect(workerPaneGlyph("cancelled")).toBe("queued");
  });
});

describe("worker pane elapsed", () => {
  test("counts a running task to the live clock", () => {
    expect(workerElapsed(task(), NOW)).toEqual({
      label: "Working for 44s",
      counting: true,
    });
    expect(
      workerElapsed(task(), NOW + 21_000),
    ).toEqual({ label: "Working for 1m 5s", counting: true });
  });

  test("measures a settled task from start to finish", () => {
    const done = task({
      status: "completed",
      finished_at: "2026-12-25T12:00:38.000Z",
      text: "Done. Sent the result to the coordinator.",
    });
    expect(workerElapsed(done, NOW + 600_000)).toEqual({
      label: "Worked for 38s",
      counting: false,
    });
  });

  test("keeps a queued task clockless and never guesses a missing stamp", () => {
    expect(workerElapsed(task({ status: "queued" }), NOW)).toEqual({
      label: "Queued",
      counting: false,
    });
    expect(
      workerElapsed(task({ created_at: null }), NOW),
    ).toEqual({ label: "Working", counting: true });
    expect(
      workerElapsed(
        task({ status: "completed", created_at: null, finished_at: null }),
        NOW,
      ),
    ).toEqual({ label: null, counting: false });
  });
});

describe("worker pane result", () => {
  test("prefers the failure, then the recorded text, then the working word", () => {
    expect(
      workerResult(
        task({ status: "failed", error: "provider exited 1", text: null }),
      ),
    ).toEqual({ kind: "error", text: "provider exited 1" });
    expect(
      workerResult(
        task({ status: "completed", text: "Done. Sent the result." }),
      ),
    ).toEqual({ kind: "text", text: "Done. Sent the result." });
    expect(workerResult(task())).toEqual({
      kind: "working",
      text: "Working...",
    });
    expect(
      workerResult(task({ status: "completed", text: null })),
    ).toBeNull();
  });

  test("suppresses a result that already is the last assistant reply", () => {
    const messages = [
      message(1, "user", "Fix the EU promo tax"),
      message(2, "assistant", "Done.  Sent the result.\n"),
    ];
    expect(
      workerResultIsDuplicate("Done. Sent the result.", messages),
    ).toBe(true);
    expect(workerResultIsDuplicate("A different summary.", messages)).toBe(false);
    expect(workerResultIsDuplicate("   ", messages)).toBe(true);
  });
});

describe("worker pane activity line", () => {
  test("reads the latest tool or shell row, not the conversation or output", () => {
    const messages = [
      message(1, "user", "Make EU promo codes apply after regional VAT"),
      message(2, "assistant", "Covering EU10 and EU20"),
      message(3, "tool", "Read 1 file"),
      message(4, "shell", "  pnpm   test promo-eu\n"),
      message(5, "diff", "diff --git a/src/tax.ts b/src/tax.ts"),
      message(6, "shell-output", "all tests passed"),
    ];
    expect(workerActivityLine(messages)).toBe("pnpm test promo-eu");
    expect(workerActivityLine([message(1, "user", "hi")])).toBeNull();
  });

  test("collapses a multi-line tool row and clamps a very long one", () => {
    expect(
      workerActivityLine([message(1, "tool", "Read 1 file\n  and edited 1 file")]),
    ).toBe("Read 1 file and edited 1 file");
    const long = "x".repeat(400);
    const line = workerActivityLine([message(1, "tool", long)]);
    expect(line?.length).toBe(120);
    expect(line?.endsWith("…")).toBe(true);
  });

  test("suppresses the trailing activity line when it is already the last transcript row", () => {
    const trailingTool = [
      message(1, "assistant", "Working on EU VAT"),
      message(2, "tool", "Read 1 file and edited 1 file"),
    ];
    expect(
      workerActivityIsDuplicate("Read 1 file and edited 1 file", trailingTool),
    ).toBe(true);
    const followedByOutput = [
      ...trailingTool,
      message(3, "assistant", "Done."),
    ];
    expect(
      workerActivityIsDuplicate("Read 1 file and edited 1 file", followedByOutput),
    ).toBe(false);
  });
});

describe("worker pane status line and task words", () => {
  test("names host, worktree folder, branch, and the model parts", () => {
    expect(workerStatusLine(task())).toEqual({
      host: "Local host",
      folder: "eu-promo-checkout",
      branch: "fix/eu-promo-checkout",
      model: "codex · gpt-6.2-sol · high",
    });
    const bare = task({
      worktree_path: null,
      branch: null,
      provider: "",
      model: "",
      reasoning_effort: null,
    });
    expect(workerStatusLine(bare)).toEqual({
      host: "Local host",
      folder: null,
      branch: null,
      model: "Harness",
    });
  });

  test("keeps plan order and only lists tasks that hold a thread", () => {
    const tasks = [
      task({ id: "a", thread_id: "thread-a" }),
      task({ id: "b", thread_id: null }),
      task({ id: "c", thread_id: "thread-c" }),
    ];
    expect(workerPaneTasks(tasks).map((entry) => entry.id)).toEqual(["a", "c"]);
  });

  test("clamps whitespace in the prompt and falls back on an empty title", () => {
    expect(
      workerPromptText(task({ prompt: "  Fix the\n tax   rules  " })),
    ).toBe("Fix the tax rules");
    expect(workerTaskTitle(task({ title: "  " }))).toBe("Untitled task");
  });
});

describe("worker pane follow-up control", () => {
  test("sends idle, queues while running, and turns busy while in flight", () => {
    expect(
      workerFollowUpControl({ prompt: "", sending: false, running: false }),
    ).toEqual({ label: "Send prompt", action: "send", disabled: true, busy: false });
    expect(
      workerFollowUpControl({ prompt: "check EU20", sending: false, running: false }),
    ).toEqual({ label: "Send prompt", action: "send", disabled: false, busy: false });
    expect(
      workerFollowUpControl({ prompt: "check EU20", sending: false, running: true }),
    ).toEqual({ label: "Queue prompt", action: "queue", disabled: false, busy: false });
    expect(
      workerFollowUpControl({ prompt: "check EU20", sending: true, running: true }),
    ).toEqual({ label: "Starting...", action: "queue", disabled: true, busy: true });
  });
});

describe("worker pane markup", () => {
  test("draws the Worker badge, Task row, prompt, elapsed, composer, and status line", () => {
    const task_ = task();
    const html = renderToStaticMarkup(
      <WorkerPane task={task_} />,
    );
    expect(html).toContain('data-worker-pane="task-tax-rules"');
    expect(html).toContain('data-worker-state="running"');
    expect(html).toContain(">Worker<");
    expect(html).toContain(">Task<");
    expect(html).toContain("tax-rules");
    expect(html).toContain("Make EU promo codes apply after regional VAT");
    expect(html).toContain("data-worker-elapsed");
    expect(html).toContain("Working for ");
    expect(html).toContain("Queue prompt");
    expect(html).toContain("data-worker-stop");
    expect(html).toContain("data-worker-status");
    expect(html).toContain("eu-promo-checkout");
    expect(html).toContain("fix/eu-promo-checkout");
    expect(html).toContain("codex · gpt-6.2-sol · high");
  });

  test("settles to Worked for with a send control instead of Stop", () => {
    const html = renderToStaticMarkup(
      <WorkerPane
        task={task({
          status: "completed",
          finished_at: "2026-12-25T12:00:38.000Z",
          text: "Done. Sent the result to the coordinator.",
        })}
      />,
    );
    expect(html).toContain("Worked for 38s");
    expect(html).toContain("Send prompt");
    expect(html).not.toContain("data-worker-stop");
    expect(html).toContain("data-worker-state-word");
  });

  test("shows a failed task's error and keeps the worker badge", () => {
    const html = renderToStaticMarkup(
      <WorkerPane
        task={task({
          status: "failed",
          error: "provider exited 1",
          finished_at: "2026-12-25T12:00:09.000Z",
        })}
      />,
    );
    expect(html).toContain("provider exited 1");
    expect(html).toContain("Failed");
    expect(html).toContain("Worked for 9s");
  });

  test("formats auto-close countdowns and lifetime banner states", () => {
    expect(formatWorkerCountdown(120_000)).toBe("2:00");
    expect(formatWorkerCountdown(61_200)).toBe("1:02");
    expect(formatWorkerCountdown(8_400)).toBe("0:09");
    expect(formatWorkerCountdown(0)).toBe("0:00");

    expect(workerLifetimeState(task(), NOW)).toEqual({
      kind: "running",
      label: "Closes 2 min after finishing",
      remainingMs: null,
      shouldAutoClose: false,
    });

    const settled = task({
      status: "completed",
      finished_at: "2026-12-25T12:00:38.000Z",
      auto_close: { kept: false, closes_at: "2026-12-25T12:02:38.000Z" },
    });
    expect(workerLifetimeState(settled, NOW)).toEqual({
      kind: "countdown",
      label: "Finished · closes in 1:54",
      remainingMs: 114_000,
      shouldAutoClose: false,
    });
    expect(workerLifetimeState(settled, NOW + 115_000).shouldAutoClose).toBe(true);
    expect(workerLifetimeState(settled, NOW, true).kind).toBe("running");

    const kept = task({
      status: "completed",
      keep_open: true,
      auto_close: { kept: true, closes_at: null },
    });
    expect(workerLifetimeState(kept, NOW)).toEqual({
      kind: "kept",
      label: null,
      remainingMs: null,
      shouldAutoClose: false,
    });
  });

  test("renders Orca lifetime banner, Keep open action, and dismiss control", () => {
    const runningHtml = renderToStaticMarkup(
      <WorkerPane task={task()} onDismiss={() => undefined} />,
    );
    expect(runningHtml).toContain("Closes 2 min after finishing");
    expect(runningHtml).toContain('data-action="worker-keep-open"');
    expect(runningHtml).toContain('data-action="dismiss-worker-pane"');

    const keptHtml = renderToStaticMarkup(
      <WorkerPane
        task={task({
          status: "completed",
          finished_at: "2026-12-25T12:00:38.000Z",
          keep_open: true,
          auto_close: { kept: true, closes_at: null },
        })}
      />,
    );
    expect(keptHtml).not.toContain('data-action="worker-keep-open"');
    expect(keptHtml).not.toContain("Closes 2 min after finishing");
  });
});
