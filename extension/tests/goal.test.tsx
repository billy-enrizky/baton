import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { GoalBanner } from "../src/workspace/GoalBanner";
import { GoalChip } from "../src/workspace/GoalChip";
import {
  formatGoalElapsed,
  GOAL_OBJECTIVE_MAX_CHARS,
  goalBannerModel,
  goalCheckCountLabel,
  goalChipAttribute,
  goalChipLabel,
  goalElapsedSeconds,
  goalObjectiveError,
  goalStateFromThread,
  goalStatusChange,
  goalStatusFromThread,
  goalStatusLabel,
  mergeThreadConfigResponse,
  parseGoalStatus,
} from "../src/workspace/goalModel";
import type { Thread } from "../src/workspace/catalog";

const NOW = Date.parse("2026-12-25T12:05:00.000Z");

function source(overrides: Record<string, unknown> = {}) {
  return {
    goal: "Ship the release",
    goal_paused: false,
    goal_status: "active",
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
      status: "active",
      startedAt: "2026-12-25T12:00:00.000Z",
      pausedAt: null,
      checks: 0,
      lastCheck: null,
    });
    expect(goalStateFromThread(source({ goal_paused: true, goal_status: "paused" }))?.status).toBe(
      "paused",
    );
    expect(goalStateFromThread(source({ goal_status: "blocked" }))?.status).toBe("blocked");
  });

  test("reads goal checks and the last check reason", () => {
    expect(goalStateFromThread(source())?.checks).toBe(0);
    expect(goalStateFromThread(source())?.lastCheck).toBeNull();
    expect(
      goalStateFromThread(source({ goal_checks: 3, goal_last_check: "Verify the test result." })),
    ).toEqual({
      objective: "Ship the release",
      status: "active",
      startedAt: "2026-12-25T12:00:00.000Z",
      pausedAt: null,
      checks: 3,
      lastCheck: "Verify the test result.",
    });
    expect(goalStateFromThread(source({ goal_checks: -2 }))?.checks).toBe(0);
    expect(goalStateFromThread(source({ goal_checks: 2.9 }))?.checks).toBe(2);
    expect(goalStateFromThread(source({ goal_checks: Number.NaN }))?.checks).toBe(0);
    expect(goalStateFromThread(source({ goal_last_check: "   " }))?.lastCheck).toBeNull();
    expect(
      goalStateFromThread(source({ goal_checks: 2, goal_last_check: "  Trim me  " }))?.lastCheck,
    ).toBe("Trim me");
  });

  test("formats the check count like Orca", () => {
    expect(goalCheckCountLabel(0)).toBeNull();
    expect(goalCheckCountLabel(-1)).toBeNull();
    expect(goalCheckCountLabel(Number.NaN)).toBeNull();
    expect(goalCheckCountLabel(1)).toBe("1 check");
    expect(goalCheckCountLabel(2)).toBe("2 checks");
    expect(goalCheckCountLabel(12.7)).toBe("12 checks");
  });

  test("parses host and provider status spellings and falls back to the legacy flag", () => {
    expect(parseGoalStatus("active")).toBe("active");
    expect(parseGoalStatus("paused")).toBe("paused");
    expect(parseGoalStatus("blocked")).toBe("blocked");
    expect(parseGoalStatus("usage_limited")).toBe("usage_limited");
    expect(parseGoalStatus("usageLimited")).toBe("usage_limited");
    expect(parseGoalStatus("limited")).toBe("usage_limited");
    expect(parseGoalStatus("budget_limited")).toBe("budget_limited");
    expect(parseGoalStatus("budgetLimited")).toBe("budget_limited");
    expect(parseGoalStatus("complete")).toBe("complete");
    expect(parseGoalStatus("completed")).toBe("complete");
    expect(parseGoalStatus("unknown")).toBe("active");
    expect(goalStatusFromThread(source({ goal_paused: true, goal_status: undefined }))).toBe(
      "paused",
    );
    expect(goalStatusFromThread(source({ goal_status: undefined }))).toBe("active");
  });

  test("labels every goal status like Orca and hides a completed banner", () => {
    expect(goalStatusLabel("active")).toBe("Goal");
    expect(goalStatusLabel("paused")).toBe("Goal paused");
    expect(goalStatusLabel("blocked")).toBe("Goal blocked");
    expect(goalStatusLabel("usage_limited")).toBe("Goal limited");
    expect(goalStatusLabel("budget_limited")).toBe("Goal limited");
    expect(goalStatusLabel("complete")).toBeNull();
    expect(goalChipLabel(null)).toBe("Goal");
    expect(goalChipLabel(goalStateFromThread(source()))).toBe("Goal");
    expect(goalChipLabel(goalStateFromThread(source({ goal_paused: true, goal_status: "paused" })))).toBe(
      "Goal paused",
    );
    expect(goalChipLabel(goalStateFromThread(source({ goal_status: "blocked" })))).toBe(
      "Goal blocked",
    );
    expect(goalChipLabel(goalStateFromThread(source({ goal_status: "budget_limited" })))).toBe(
      "Goal limited",
    );
    expect(goalChipLabel(goalStateFromThread(source({ goal_status: "complete" })))).toBe(
      "Goal complete",
    );
    expect(goalChipAttribute(null)).toBe("none");
    expect(goalChipAttribute(goalStateFromThread(source()))).toBe("active");
    expect(goalChipAttribute(goalStateFromThread(source({ goal_paused: true, goal_status: "paused" })))).toBe(
      "paused",
    );
    expect(goalChipAttribute(goalStateFromThread(source({ goal_status: "blocked" })))).toBe(
      "blocked",
    );
  });

  test("offers the same status change as Orca for each state", () => {
    expect(goalStatusChange("active")).toBe("pause");
    expect(goalStatusChange("paused")).toBe("resume");
    expect(goalStatusChange("blocked")).toBe("resume");
    expect(goalStatusChange("usage_limited")).toBe("resume");
    expect(goalStatusChange("budget_limited")).toBeNull();
    expect(goalStatusChange("complete")).toBeNull();
  });

  test("builds the banner model and omits a missing clock", () => {
    expect(goalBannerModel(null, NOW)).toBeNull();
    expect(goalBannerModel(source(), NOW)).toEqual({
      label: "Goal",
      objective: "Ship the release",
      elapsed: "5m 0s",
      status: "active",
      checks: 0,
      lastCheck: null,
    });
    expect(
      goalBannerModel(source({ goal_checks: 2, goal_last_check: "Verify the test result." }), NOW),
    ).toEqual({
      label: "Goal",
      objective: "Ship the release",
      elapsed: "5m 0s",
      status: "active",
      checks: 2,
      lastCheck: "Verify the test result.",
    });
    expect(
      goalBannerModel(
        source({
          goal_paused: true,
          goal_status: "paused",
          goal_paused_at: "2026-12-25T12:02:00.000Z",
        }),
        NOW,
      ),
    ).toEqual({
      label: "Goal paused",
      objective: "Ship the release",
      elapsed: "2m 0s",
      status: "paused",
      checks: 0,
      lastCheck: null,
    });
    expect(goalBannerModel(source({ goal_status: "blocked" }), NOW)).toEqual({
      label: "Goal blocked",
      objective: "Ship the release",
      elapsed: "5m 0s",
      status: "blocked",
      checks: 0,
      lastCheck: null,
    });
    expect(goalBannerModel(source({ goal_status: "usage_limited" }), NOW)?.label).toBe(
      "Goal limited",
    );
    expect(goalBannerModel(source({ goal_status: "budget_limited" }), NOW)?.label).toBe(
      "Goal limited",
    );
    expect(goalBannerModel(source({ goal_status: "complete" }), NOW)).toBeNull();
    expect(goalBannerModel(source({ goal_started_at: null }), NOW)).toEqual({
      label: "Goal",
      objective: "Ship the release",
      elapsed: null,
      status: "active",
      checks: 0,
      lastCheck: null,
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
    goal_status: "active",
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
    expect(merged.goal_status).toBe("active");
    expect(merged.goal_started_at).toBe("2026-12-25T12:00:00.000Z");
    expect(merged.goal_paused_at).toBeNull();
  });

  test("host-returned goal fields replace the local ones, including a clear", () => {
    const paused = mergeThreadConfigResponse(current, {
      id: "thread-1",
      goal: "Ship the release",
      goal_paused: true,
      goal_status: "paused",
      goal_started_at: "2026-12-25T12:00:00.000Z",
      goal_paused_at: "2026-12-25T12:05:00.000Z",
    });
    expect(paused.goal_paused).toBe(true);
    expect(paused.goal_status).toBe("paused");
    expect(paused.goal_paused_at).toBe("2026-12-25T12:05:00.000Z");
    const blocked = mergeThreadConfigResponse(current, {
      id: "thread-1",
      goal_status: "blocked",
    });
    expect(blocked.goal_status).toBe("blocked");
    const cleared = mergeThreadConfigResponse(current, {
      id: "thread-1",
      goal: null,
      goal_paused: false,
      goal_status: "active",
      goal_started_at: null,
      goal_paused_at: null,
    });
    expect(cleared.goal).toBeNull();
    expect(cleared.goal_started_at).toBeNull();
  });

  test("goal checks survive a host response that omits them and update when returned", () => {
    const withChecks: Thread = {
      ...current,
      goal_checks: 2,
      goal_last_check: "Verify the test result.",
    };
    const omitted = mergeThreadConfigResponse(withChecks, { id: "thread-1", provider: "claude" });
    expect(omitted.goal_checks).toBe(2);
    expect(omitted.goal_last_check).toBe("Verify the test result.");
    const updated = mergeThreadConfigResponse(withChecks, {
      id: "thread-1",
      goal_checks: 3,
      goal_last_check: "One more fix.",
    });
    expect(updated.goal_checks).toBe(3);
    expect(updated.goal_last_check).toBe("One more fix.");
    const cleared = mergeThreadConfigResponse(withChecks, {
      id: "thread-1",
      goal: null,
      goal_checks: 0,
      goal_last_check: null,
    });
    expect(cleared.goal_checks).toBe(0);
    expect(cleared.goal_last_check).toBeNull();
  });

  test("a host that omits goal_status still updates the status from goal_paused", () => {
    const active = mergeThreadConfigResponse(
      { ...current, goal_paused: false, goal_status: "active" },
      { id: "thread-1", goal_paused: true },
    );
    expect(active.goal_paused).toBe(true);
    expect(active.goal_status).toBe("paused");
    const paused = mergeThreadConfigResponse(
      { ...current, goal_paused: true, goal_status: "paused" },
      { id: "thread-1", goal_paused: false },
    );
    expect(paused.goal_paused).toBe(false);
    expect(paused.goal_status).toBe("active");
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

  test("a goal with checks shows the Orca count, singular or plural", () => {
    const one = goalBannerModel(source({ goal_checks: 1, goal_last_check: "Verify the test result." }), NOW);
    if (!one) throw new Error("expected a banner model");
    const oneHtml = renderToStaticMarkup(
      <GoalBanner model={one} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(oneHtml).toContain("data-goal-checks");
    expect(oneHtml).toContain("1 check");
    expect(oneHtml).not.toContain("1 checks");
    const two = goalBannerModel(source({ goal_checks: 2 }), NOW);
    if (!two) throw new Error("expected a banner model");
    const twoHtml = renderToStaticMarkup(
      <GoalBanner model={two} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(twoHtml).toContain("2 checks");
    const plain = goalBannerModel(source(), NOW);
    if (!plain) throw new Error("expected a banner model");
    const none = renderToStaticMarkup(
      <GoalBanner model={plain} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(none).not.toContain("data-goal-checks");
    expect(none).not.toContain("data-goal-last-check");
  });

  test("a paused banner offers Resume instead of Pause", () => {
    const paused = goalBannerModel(source({ goal_paused: true, goal_status: "paused" }), NOW);
    if (!paused) throw new Error("expected a banner model");
    const html = renderToStaticMarkup(
      <GoalBanner model={paused} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(html).toContain('data-goal-state="paused"');
    expect(html).toContain("Goal paused");
    expect(html).toContain('aria-label="Resume goal"');
    expect(html).not.toContain('aria-label="Pause goal"');
  });

  test("blocked and usage-limited banners resume; a spent budget only clears", () => {
    for (const status of ["blocked", "usage_limited"] as const) {
      const model = goalBannerModel(source({ goal_status: status }), NOW);
      if (!model) throw new Error(`expected a banner model for ${status}`);
      const html = renderToStaticMarkup(
        <GoalBanner model={model} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
      );
      expect(html).toContain(`data-goal-state="${status}"`);
      expect(html).toContain('aria-label="Resume goal"');
      expect(html).not.toContain('aria-label="Pause goal"');
    }
    const limited = goalBannerModel(source({ goal_status: "budget_limited" }), NOW);
    if (!limited) throw new Error("expected a banner model");
    const html = renderToStaticMarkup(
      <GoalBanner model={limited} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
    );
    expect(html).toContain("Goal limited");
    expect(html).toContain('aria-label="Clear goal"');
    expect(html).not.toContain('aria-label="Resume goal"');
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
        goal={goalStateFromThread(source({ goal_paused: true, goal_status: "paused" }))}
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

  test("a running goal action keeps its own spinner and label", () => {
    const html = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source())}
        busy
        busyAction="pause"
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(html).toContain("Pausing...");
    expect(html).toContain("Update goal");
    expect(html).toContain("Clear goal");
    // Trigger plus the one running action.
    expect(html.split("data-spinner").length - 1).toBe(2);
  });

  test("a paused goal shows a resume spinner and a cleared goal shows a clear spinner", () => {
    const paused = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source({ goal_paused: true, goal_status: "paused" }))}
        busy
        busyAction="resume"
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(paused).toContain("Resuming...");
    const cleared = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source())}
        busy
        busyAction="clear"
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(cleared).toContain("Clearing...");
  });

  test("a failed goal action shows a plain error with Try again inside the popover", () => {
    const html = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source())}
        actionError="Baton Helper is not responding."
        onRetry={noop}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(html).toContain("data-goal-menu-error");
    expect(html).toContain("Baton Helper is not responding.");
    expect(html).toContain('data-action="retry-goal-action"');
    expect(html).toContain("Try again");
    const clean = renderToStaticMarkup(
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
    expect(clean).not.toContain("data-goal-menu-error");
  });

  test("a blocked chip resumes, and a completed chip only clears or replaces", () => {
    const blocked = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source({ goal_status: "blocked" }))}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(blocked).toContain('data-goal="blocked"');
    expect(blocked).toContain("Goal blocked");
    expect(blocked).toContain("Resume goal");
    const complete = renderToStaticMarkup(
      <GoalChip
        goal={goalStateFromThread(source({ goal_status: "complete" }))}
        open
        onOpenChange={noop}
        onSet={noop}
        onPause={noop}
        onResume={noop}
        onClear={noop}
      />,
    );
    expect(complete).toContain('data-goal="complete"');
    expect(complete).toContain("Goal complete");
    expect(complete).toContain("Clear goal");
    expect(complete).toContain("Update goal");
    expect(complete).not.toContain("Pause goal");
    expect(complete).not.toContain("Resume goal");
  });
});
