import type { Thread } from "./catalog";

export type GoalAction = "set" | "pause" | "resume" | "clear";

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
