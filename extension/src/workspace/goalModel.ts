import type { Thread } from "./catalog";

export type GoalAction = "set" | "pause" | "resume" | "clear";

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
  return {
    ...current,
    ...configured,
    permission_mode: configured.permission_mode ?? current.permission_mode,
    goal: configured.goal !== undefined ? configured.goal : current.goal,
    goal_paused: configured.goal_paused ?? current.goal_paused,
    goal_started_at:
      configured.goal_started_at !== undefined
        ? configured.goal_started_at
        : current.goal_started_at,
    goal_paused_at:
      configured.goal_paused_at !== undefined
        ? configured.goal_paused_at
        : current.goal_paused_at,
  };
}

export type GoalState = {
  objective: string;
  paused: boolean;
  startedAt: string | null;
  pausedAt: string | null;
};

export type GoalBannerModel = {
  label: string;
  objective: string;
  elapsed: string | null;
  paused: boolean;
};

type GoalSource = Pick<
  Thread,
  "goal" | "goal_paused" | "goal_started_at" | "goal_paused_at"
>;

export function goalStateFromThread(
  thread: GoalSource | null | undefined,
): GoalState | null {
  const objective = thread?.goal?.trim();
  if (!objective) return null;
  return {
    objective,
    paused: Boolean(thread?.goal_paused),
    startedAt: thread?.goal_started_at ?? null,
    pausedAt: thread?.goal_paused_at ?? null,
  };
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

export function goalStatusLabel(paused: boolean): string {
  return paused ? "Goal paused" : "Goal";
}

export function goalBannerModel(
  thread: GoalSource | null | undefined,
  nowMs: number,
): GoalBannerModel | null {
  const state = goalStateFromThread(thread);
  if (!state) return null;
  const seconds = goalElapsedSeconds(state.startedAt, state.pausedAt, nowMs);
  return {
    label: goalStatusLabel(state.paused),
    objective: state.objective,
    elapsed: seconds === null ? null : formatGoalElapsed(seconds),
    paused: state.paused,
  };
}

export function goalChipLabel(state: GoalState | null): string {
  if (!state) return "Goal";
  return goalStatusLabel(state.paused);
}

export function goalChipAttribute(state: GoalState | null): "none" | "active" | "paused" {
  if (!state) return "none";
  return state.paused ? "paused" : "active";
}
