import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { GoalBanner } from "../src/workspace/GoalBanner";
import { GoalChip } from "../src/workspace/GoalChip";
import {
  formatGoalElapsed,
  GOAL_OBJECTIVE_MAX_CHARS,
  goalBannerModel,
  goalChipAttribute,
  goalChipLabel,
  goalElapsedSeconds,
  goalObjectiveError,
  goalStateFromThread,
  goalStatusLabel,
  mergeThreadConfigResponse,
} from "../src/workspace/goalModel";
import type { Thread } from "../src/workspace/catalog";

const NOW = Date.parse("2026-12-25T12:05:00.000Z");

function source(overrides: Record<string, unknown> = {}) {
  return {
    goal: "Ship the release",
    goal_paused: false,
    goal_started_at: "2026-12-25T12:00:00.000Z",
    goal_paused_at: null,
    ...overrides,
  };
}

describe("goal clock", () => {
  test("formats elapsed like Orca: seconds, minutes, hours", () => {
    expect(formatGoalElapsed(0)).toBe("0s");
    expect(formatGoalElapsed(7.9)).toBe("7s");
    expect(formatGoalElapsed(59)).toBe("59s");
    expect(formatGoalElapsed(60)).toBe("1m 0s");
    expect(formatGoalElapsed(125)).toBe("2m 5s");
    expect(formatGoalElapsed(3600)).toBe("1h 0m");
    expect(formatGoalElapsed(3725)).toBe("1h 2m");
    expect(formatGoalElapsed(Number.NaN)).toBe("0s");
    expect(formatGoalElapsed(-4)).toBe("0s");
  });

  test("reads the Baton goal clock from the stored instants", () => {
    const startedAt = "2026-12-25T12:00:00.000Z";
    expect(goalElapsedSeconds(startedAt, null, NOW)).toBe(300);
    expect(goalElapsedSeconds(startedAt, "2026-12-25T12:01:30.000Z", NOW)).toBe(90);
    expect(goalElapsedSeconds(startedAt, null, Date.parse(startedAt) - 5000)).toBe(0);
    expect(goalElapsedSeconds(null, null, NOW)).toBeNull();
    expect(goalElapsedSeconds("not-a-date", null, NOW)).toBeNull();
  });

  test("a resumed goal counts only active time", () => {
    const startedAt = "2026-12-25T12:00:00.000Z";
    const pausedAt = "2026-12-25T12:01:00.000Z";
    const shiftedStart = "2026-12-25T12:02:00.000Z";
    expect(goalElapsedSeconds(startedAt, pausedAt, NOW)).toBe(60);
    expect(goalElapsedSeconds(shiftedStart, null, NOW)).toBe(180);
  });
});

describe("goal state", () => {
  test("maps the thread fields to a goal or none", () => {
    expect(goalStateFromThread(null)).toBeNull();
    expect(goalStateFromThread(source({ goal: "   " }))).toBeNull();
    expect(goalStateFromThread(source({ goal: "  Trim me  " }))).toEqual({
      objective: "Trim me",
      paused: false,
      startedAt: "2026-12-25T12:00:00.000Z",
      pausedAt: null,
    });
    expect(goalStateFromThread(source({ goal_paused: true }))?.paused).toBe(true);
  });

  test("labels active and paused goals like Orca", () => {
    expect(goalStatusLabel(false)).toBe("Goal");
    expect(goalStatusLabel(true)).toBe("Goal paused");
    expect(goalChipLabel(null)).toBe("Goal");
    expect(goalChipLabel(goalStateFromThread(source()))).toBe("Goal");
    expect(goalChipLabel(goalStateFromThread(source({ goal_paused: true })))).toBe("Goal paused");
    expect(goalChipAttribute(null)).toBe("none");
    expect(goalChipAttribute(goalStateFromThread(source()))).toBe("active");
    expect(goalChipAttribute(goalStateFromThread(source({ goal_paused: true })))).toBe("paused");
  });

  test("builds the banner model and omits a missing clock", () => {
    expect(goalBannerModel(null, NOW)).toBeNull();
    expect(goalBannerModel(source(), NOW)).toEqual({
      label: "Goal",
      objective: "Ship the release",
      elapsed: "5m 0s",
      paused: false,
    });
    expect(
      goalBannerModel(
        source({
          goal_paused: true,
          goal_paused_at: "2026-12-25T12:02:00.000Z",
        }),
        NOW,
      ),
    ).toEqual({
      label: "Goal paused",
      objective: "Ship the release",
      elapsed: "2m 0s",
      paused: true,
    });
    expect(goalBannerModel(source({ goal_started_at: null }), NOW)).toEqual({
      label: "Goal",
      objective: "Ship the release",
      elapsed: null,
      paused: false,
    });
  });
});

describe("goal objective validation", () => {
  test("accepts a one-line objective inside the host limit", () => {
    expect(goalObjectiveError("Ship the release")).toBeNull();
    expect(goalObjectiveError("  ship it  ")).toBeNull();
    expect(goalObjectiveError("x".repeat(GOAL_OBJECTIVE_MAX_CHARS))).toBeNull();
    expect(goalObjectiveError("🚀".repeat(GOAL_OBJECTIVE_MAX_CHARS))).toBeNull();
  });

  test("rejects empty, multiline, and oversized objectives", () => {
    expect(goalObjectiveError("")).toMatch(/Enter a goal/);
    expect(goalObjectiveError("   ")).toMatch(/Enter a goal/);
    expect(goalObjectiveError("ship\nnow")).toMatch(/one line/);
    expect(goalObjectiveError("ship\rnow")).toMatch(/one line/);
    expect(goalObjectiveError("x".repeat(GOAL_OBJECTIVE_MAX_CHARS + 1))).toMatch(/2000/);
    expect(goalObjectiveError("🚀".repeat(GOAL_OBJECTIVE_MAX_CHARS + 1))).toMatch(/2000/);
  });
});

describe("thread-config merge", () => {
  const current: Thread = {
    id: "thread-1",
    title: "Goal thread",
    cwd: "/tmp/project",
    provider: "codex",
    model: "gpt-5",
    effort: "high",
    permission_mode: "acceptEdits",
    goal: "Ship the release",
    goal_paused: false,
    goal_started_at: "2026-12-25T12:00:00.000Z",
    goal_paused_at: null,
  };

  test("an older host response keeps the goal and permission the client knows", () => {
    const merged = mergeThreadConfigResponse(current, {
      id: "thread-1",
      provider: "claude",
      model: "claude-opus-5-5",
      effort: "medium",
    });
    expect(merged.provider).toBe("claude");
    expect(merged.model).toBe("claude-opus-5-5");
    expect(merged.effort).toBe("medium");
    expect(merged.permission_mode).toBe("acceptEdits");
    expect(merged.goal).toBe("Ship the release");
    expect(merged.goal_paused).toBe(false);
    expect(merged.goal_started_at).toBe("2026-12-25T12:00:00.000Z");
    expect(merged.goal_paused_at).toBeNull();
  });

  test("host-returned goal fields replace the local ones, including a clear", () => {
    const paused = mergeThreadConfigResponse(current, {
      id: "thread-1",
      goal: "Ship the release",
      goal_paused: true,
      goal_started_at: "2026-12-25T12:00:00.000Z",
      goal_paused_at: "2026-12-25T12:05:00.000Z",
    });
    expect(paused.goal_paused).toBe(true);
    expect(paused.goal_paused_at).toBe("2026-12-25T12:05:00.000Z");
    const cleared = mergeThreadConfigResponse(current, {
      id: "thread-1",
      goal: null,
      goal_paused: false,
      goal_started_at: null,
      goal_paused_at: null,
    });
    expect(cleared.goal).toBeNull();
    expect(cleared.goal_started_at).toBeNull();
  });
});

describe("goal banner markup", () => {
  const model = goalBannerModel(source(), NOW);

  test("renders the Orca banner line with elapsed clock and actions", () => {
    if (!model) throw new Error("expected a banner model");
    const html = renderToStaticMarkup(
      <GoalBanner model={model} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(html).toContain("data-goal-banner");
    expect(html).toContain('data-goal-state="active"');
    expect(html).toContain("Goal");
    expect(html).toContain("Ship the release");
    expect(html).toContain(" • 5m 0s");
    expect(html).toContain('aria-label="Clear goal"');
    expect(html).toContain('aria-label="Pause goal"');
    expect(html).toContain('aria-label="Show full goal"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain('aria-label="Resume goal"');
  });

  test("a paused banner offers Resume instead of Pause", () => {
    const paused = goalBannerModel(source({ goal_paused: true }), NOW);
    if (!paused) throw new Error("expected a banner model");
    const html = renderToStaticMarkup(
      <GoalBanner model={paused} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(html).toContain('data-goal-state="paused"');
    expect(html).toContain("Goal paused");
    expect(html).toContain('aria-label="Resume goal"');
    expect(html).not.toContain('aria-label="Pause goal"');
  });
});

describe("goal chip markup", () => {
  const noop = () => {};

  test("the closed chip names the goal state without a dialog", () => {
    const html = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source())}
        open={false}
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(html).toContain('data-action="open-goal-menu"');
    expect(html).toContain('data-goal="active"');
    expect(html).not.toContain("data-goal-menu");
  });

  test("the open popover offers the objective form and goal actions", () => {
    const html = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source())}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(html).toContain("data-goal-menu");
    expect(html).toContain("data-goal-input");
    expect(html).toContain("One line, sent with each turn until paused or cleared.");
    expect(html).toContain("Update goal");
    expect(html).toContain("Pause goal");
    expect(html).toContain("Clear goal");
    expect(html).not.toContain("Resume goal");
  });

  test("an empty goal opens a plain set form and a paused goal offers resume", () => {
    const empty = renderToStaticMarkup(
      <GoalChip
        goal={null}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(empty).toContain('data-goal="none"');
    expect(empty).toContain("Set goal");
    expect(empty).not.toContain("Clear goal");
    const paused = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source({ goal_paused: true }))}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(paused).toContain('data-goal="paused"');
    expect(paused).toContain("Resume goal");
  });
});
