import { describe, expect, test } from "bun:test";
import type { ThreadSummary } from "../src/workspace/catalog";
import {
  awaitThreadIdle,
  deleteButtonLabel,
  isThreadGoneError,
  neighborThreadAfterDelete,
  shortThreadId,
  threadDeleteTitle,
  THREAD_DELETE_BODY,
} from "../src/workspace/threadDeleteModel";

function summary(id: string, overrides: Partial<ThreadSummary> = {}): ThreadSummary {
  return {
    id,
    title: id,
    cwd: "/repo",
    provider: "codex",
    running_turns: 0,
    archived: false,
    ...overrides,
  };
}

describe("thread delete model", () => {
  test("builds confirmation copy without separator characters", () => {
    expect(threadDeleteTitle("  Fix tab broker  ")).toBe(
      'Delete thread "Fix tab broker"?',
    );
    expect(threadDeleteTitle("   ")).toBe('Delete thread "Untitled thread"?');
    expect(THREAD_DELETE_BODY).toContain("Workspace files stay on disk.");
    expect(THREAD_DELETE_BODY).not.toContain("·");
    expect(THREAD_DELETE_BODY).not.toContain("|");
    expect(shortThreadId("1234567890")).toBe("12345678");
    expect(shortThreadId("short")).toBe("short");
  });

  test("names the busy confirmation labels", () => {
    expect(deleteButtonLabel(null)).toBe("Delete thread");
    expect(deleteButtonLabel("stopping")).toBe("Stopping turn...");
    expect(deleteButtonLabel("deleting")).toBe("Deleting...");
  });

  test("picks the next live neighbor, then the previous one, then none", () => {
    const threads = [
      summary("first", { archived: true }),
      summary("second"),
      summary("target"),
      summary("third"),
      summary("fourth", { archived: true }),
    ];
    expect(neighborThreadAfterDelete(threads, ["target"], "target")?.id).toBe("third");
    expect(
      neighborThreadAfterDelete(
        [summary("first"), summary("second"), summary("target")],
        ["target"],
        "target",
      )?.id,
    ).toBe("second");
    expect(
      neighborThreadAfterDelete([summary("target")], ["target"], "target"),
    ).toBeNull();
    expect(
      neighborThreadAfterDelete(threads, ["third", "target"], "target")?.id,
    ).toBe("second");
    expect(neighborThreadAfterDelete([], ["target"], "target")).toBeNull();
  });

  test("waits for a running turn to settle with bounded polling", async () => {
    let now = 0;
    const replies = [
      [summary("target", { running_turns: 1 })],
      [summary("target", { running_turns: 1 })],
      [summary("target", { running_turns: 0 })],
    ];
    let calls = 0;
    const outcome = await awaitThreadIdle(
      async () => replies[Math.min(calls++, replies.length - 1)] ?? [],
      "target",
      {
        timeoutMs: 1000,
        intervalMs: 100,
        now: () => now,
        sleep: async (ms) => {
          now += ms;
        },
      },
    );
    expect(outcome).toBe("idle");
    expect(calls).toBe(3);
  });

  test("reports gone and timeout before deleting again", async () => {
    expect(await awaitThreadIdle(async () => [], "target", { timeoutMs: 1000 })).toBe(
      "gone",
    );
    let now = 0;
    const timeout = await awaitThreadIdle(
      async () => [summary("target", { running_turns: 1 })],
      "target",
      {
        timeoutMs: 200,
        intervalMs: 100,
        now: () => now,
        sleep: async (ms) => {
          now += ms;
        },
      },
    );
    expect(timeout).toBe("timeout");
  });

  test("recognizes the host not_found message", () => {
    expect(isThreadGoneError("no thread matches abc")).toBe(true);
    expect(isThreadGoneError("cannot delete thread: a turn is running")).toBe(false);
  });
});
