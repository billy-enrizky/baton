import type { Thread } from "./catalog";

export type GoalAction = "set" | "pause" | "resume" | "clear";

/**
 * Goal lifecycle from the host: local `/goal` produces active and paused, a
 * provider goal frame can also report blocked, limited, or complete.
 */
export type GoalStatus =
  | "active"
  | "paused"
  | "blocked"
  | "usage_limited"
  | "budget_limited"
  | "complete";

/** Matches the host's `MAX_GOAL_CHARS` limit. */
export const GOAL_OBJECTIVE_MAX_CHARS = 2000;

/**
 * Client-side gate for the goal form. The host rejects the same inputs, this
 * keeps the popover from sending a request it knows will fail.
 */
export function goalObjectiveError(value: string): string | null {
  const trimmed = value.trim();
  if (!trimmed) return "Enter a goal to set.";
  if (/[\r\n]/.test(trimmed)) return "Keep the goal on one line.";
  if (Array.from(trimmed).length > GOAL_OBJECTIVE_MAX_CHARS) {
    return `Keep the goal under ${GOAL_OBJECTIVE_MAX_CHARS} characters.`;
  }
  return null;
}

export type ThreadConfigResponse = Partial<Thread> & { id: string };

/**
 * Applies a `thread-config` response without dropping fields an older host
 * omits from that response (goal and permission state). The host returns them;
 * merging keeps the banner and chip correct if it does not.
 */
export function mergeThreadConfigResponse(
  current: Thread,
  configured: ThreadConfigResponse,
): Thread {
  const goalStatus =
    configured.goal_status ??
    (configured.goal_paused !== undefined
      ? configured.goal_paused
        ? "paused"
        : "active"
      : current.goal_status);
  return {
    ...current,
    ...configured,
    permission_mode: configured.permission_mode ?? current.permission_mode,
    goal: configured.goal !== undefined ? configured.goal : current.goal,
    goal_paused: configured.goal_paused ?? current.goal_paused,
    goal_status: goalStatus,
    goal_started_at:
      configured.goal_started_at !== undefined
        ? configured.goal_started_at
        : current.goal_started_at,
    goal_paused_at:
      configured.goal_paused_at !== undefined
        ? configured.goal_paused_at
        : current.goal_paused_at,
    goal_checks: configured.goal_checks ?? current.goal_checks,
    goal_last_check:
      configured.goal_last_check !== undefined
        ? configured.goal_last_check
        : current.goal_last_check,
  };
}

export type GoalState = {
  objective: string;
  status: GoalStatus;
  startedAt: string | null;
  pausedAt: string | null;
  /** Goal checks observed for the current objective; Orca shows this as `N checks`. */
  checks: number;
  /** The newest check reason, shown in the collapsible `Last goal check`. */
  lastCheck: string | null;
};

export type GoalBannerModel = {
  label: string;
  objective: string;
  elapsed: string | null;
  status: GoalStatus;
  checks: number;
  lastCheck: string | null;
};

type GoalSource = Pick<
  Thread,
  | "goal"
  | "goal_paused"
  | "goal_status"
  | "goal_started_at"
  | "goal_paused_at"
  | "goal_checks"
  | "goal_last_check"
>;

/** Accepts the host spelling plus the provider spellings a host may pass through. */
export function parseGoalStatus(value: unknown): GoalStatus {
  switch (typeof value === "string" ? value.trim() : "") {
    case "paused":
      return "paused";
    case "blocked":
      return "blocked";
    case "usageLimited":
    case "usage_limited":
    case "limited":
      return "usage_limited";
    case "budgetLimited":
    case "budget_limited":
      return "budget_limited";
    case "complete":
    case "completed":
      return "complete";
    default:
      return "active";
  }
}

/** Reads the lifecycle from a thread, falling back to the legacy boolean. */
export function goalStatusFromThread(
  thread: GoalSource | null | undefined,
): GoalStatus {
  if (thread?.goal_status) return parseGoalStatus(thread.goal_status);
  return thread?.goal_paused ? "paused" : "active";
}

export function goalStateFromThread(
  thread: GoalSource | null | undefined,
): GoalState | null {
  const objective = thread?.goal?.trim();
  if (!objective) return null;
  const rawChecks = thread?.goal_checks;
  const checks =
    typeof rawChecks === "number" && Number.isFinite(rawChecks)
      ? Math.max(0, Math.floor(rawChecks))
      : 0;
  const lastCheck = thread?.goal_last_check?.trim() || null;
  return {
    objective,
    status: goalStatusFromThread(thread),
    startedAt: thread?.goal_started_at ?? null,
    pausedAt: thread?.goal_paused_at ?? null,
    checks,
    lastCheck,
  };
}

/** Orca `{{count}} check` / `{{count}} checks`; null hides the count. */
export function goalCheckCountLabel(checks: number): string | null {
  if (!Number.isFinite(checks) || checks < 1) return null;
  const count = Math.floor(checks);
  return count === 1 ? "1 check" : `${count} checks`;
}

/** Orca `formatAgentSessionThreadGoalElapsed`: Xs, Xm Ys, Xh Ym. */
export function formatGoalElapsed(totalSeconds: number): string {
  if (!Number.isFinite(totalSeconds)) return "0s";
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (hours > 0) return `${hours}h ${minutes}m`;
  return minutes > 0 ? `${minutes}m ${seconds % 60}s` : `${seconds}s`;
}

/**
 * Baton's `GoalClock::elapsed_seconds`: elapsed is `(paused_at or now) -
 * started_at`, and a resume already shifted `started_at` past every paused
 * span, so paused time is never counted.
 */
export function goalElapsedSeconds(
  startedAt: string | null | undefined,
  pausedAt: string | null | undefined,
  nowMs: number,
): number | null {
  if (!startedAt) return null;
  const started = Date.parse(startedAt);
  if (Number.isNaN(started)) return null;
  const end = pausedAt ? Date.parse(pausedAt) : nowMs;
  if (Number.isNaN(end)) return null;
  return Math.max(0, Math.floor((end - started) / 1000));
}

/** Orca `nativeChatThreadGoalStatusLabel`: a completed goal hides its banner. */
export function goalStatusLabel(status: GoalStatus): string | null {
  switch (status) {
    case "active":
      return "Goal";
    case "paused":
      return "Goal paused";
    case "blocked":
      return "Goal blocked";
    case "usage_limited":
    case "budget_limited":
      return "Goal limited";
    case "complete":
      return null;
  }
}

/**
 * Orca `agentSessionThreadGoalStatusChange`: paused, blocked, and usage-limited
 * goals resume; a spent budget or a completed goal only clears or is replaced.
 */
export function goalStatusChange(
  status: GoalStatus,
): "pause" | "resume" | null {
  switch (status) {
    case "active":
      return "pause";
    case "paused":
    case "blocked":
    case "usage_limited":
      return "resume";
    case "budget_limited":
    case "complete":
      return null;
  }
}

export function goalBannerModel(
  thread: GoalSource | null | undefined,
  nowMs: number,
): GoalBannerModel | null {
  const state = goalStateFromThread(thread);
  if (!state) return null;
  const label = goalStatusLabel(state.status);
  if (label === null) return null;
  const seconds = goalElapsedSeconds(state.startedAt, state.pausedAt, nowMs);
  return {
    label,
    objective: state.objective,
    elapsed: seconds === null ? null : formatGoalElapsed(seconds),
    status: state.status,
    checks: state.checks,
    lastCheck: state.lastCheck,
  };
}

/** The composer chip stays available for a completed goal so it can be cleared or replaced. */
export function goalChipLabel(state: GoalState | null): string {
  if (!state) return "Goal";
  return goalStatusLabel(state.status) ?? "Goal complete";
}

export function goalChipAttribute(state: GoalState | null): "none" | GoalStatus {
  if (!state) return "none";
  return state.status;
}
