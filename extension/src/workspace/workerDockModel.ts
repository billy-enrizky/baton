import type { Subagent } from "./catalog";
import { formatRelativeTime } from "./relativeTime";
import { formatTurnDuration } from "./turnStatus";

export type WorkerDockState =
  | "running"
  | "done"
  | "failed"
  | "stopped"
  | "unexpected";

export type WorkerDockGlyph = "running" | "done" | "failed" | "queued";

export type WorkerDockRow = {
  key: string;
  subagent: Subagent;
  state: WorkerDockState;
  stateLabel: string;
  glyph: WorkerDockGlyph;
  title: string;
  detail: string | null;
  facts: string;
  startedAt: number | null;
  changedAt: number | null;
};

export type WorkerDockSummary = {
  total: number;
  running: number;
  failed: number;
  settled: number;
  label: string;
  spoken: string;
  topGlyph: WorkerDockGlyph;
  latestTitle: string;
};

/// One row's identity across live refreshes: the turn, the start stamp kept
/// from start through settle, and the name. The host does not return call id
/// in the subagents listing, and the start stamp is stamped once per run.
export function subagentKey(subagent: Subagent) {
  return `${subagent.thread_id}:${subagent.turn}:${subagent.started_at}:${subagent.name}`;
}

const STATE_LABELS: Record<WorkerDockState, string> = {
  running: "Running",
  done: "Done",
  failed: "Failed",
  stopped: "Stopped",
  unexpected: "Stopped unexpectedly",
};

/// Maps a provider's subagent status to the four attention tiers the dock
/// draws. Adapter statuses in use are `running`, `done`, `failed`,
/// `interrupted`, `stopped`, and `unknown` (a child left running at turn end).
export function workerDockState(status: string): WorkerDockState {
  const normalized = status.trim().toLowerCase();
  if (normalized === "running") return "running";
  if (
    normalized === "failed" ||
    normalized === "error" ||
    normalized === "errored"
  ) {
    return "failed";
  }
  if (
    normalized === "unknown" ||
    normalized === "lost" ||
    normalized === "unavailable"
  ) {
    return "unexpected";
  }
  if (
    normalized === "done" ||
    normalized === "completed" ||
    normalized === "complete" ||
    normalized === "succeeded" ||
    normalized === "success"
  ) {
    return "done";
  }
  return "stopped";
}

function workerDockGlyph(state: WorkerDockState): WorkerDockGlyph {
  if (state === "failed" || state === "unexpected") return "failed";
  if (state === "running") return "running";
  if (state === "stopped") return "queued";
  return "done";
}

function stamp(value: string | null | undefined) {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function subagentDockRow(subagent: Subagent): WorkerDockRow {
  const state = workerDockState(subagent.status);
  const detail = subagent.detail?.trim() || null;
  const facts = [
    subagent.provider.trim(),
    subagent.effort ? `${subagent.effort} effort` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  return {
    key: subagentKey(subagent),
    subagent,
    state,
    stateLabel: STATE_LABELS[state],
    glyph: workerDockGlyph(state),
    title: subagent.name.trim() || "Subagent",
    detail,
    facts,
    startedAt: stamp(subagent.started_at),
    changedAt: stamp(subagent.finished_at) ?? stamp(subagent.started_at),
  };
}

const TIER: Record<WorkerDockGlyph, number> = {
  failed: 0,
  running: 1,
  queued: 2,
  done: 3,
};

/// Attention first: failed, running, stopped, done; within a tier the most
/// recently changed row first, rows with no readable time last, then by key.
export function sortWorkerDockRows(rows: WorkerDockRow[]) {
  return [...rows].sort((a, b) => {
    return (
      TIER[a.glyph] - TIER[b.glyph] ||
      Number(a.changedAt === null) - Number(b.changedAt === null) ||
      (b.changedAt ?? 0) - (a.changedAt ?? 0) ||
      a.key.localeCompare(b.key)
    );
  });
}

/// The dock scopes to the current thread's latest turn that has subagents,
/// so an older turn's roster cannot crowd the live one.
export function latestTurnSubagents(subagents: Subagent[], threadId: string) {
  const scoped = subagents.filter((entry) => entry.thread_id === threadId);
  if (scoped.length === 0) return [];
  const latest = Math.max(...scoped.map((entry) => entry.turn));
  return sortWorkerDockRows(
    scoped.filter((entry) => entry.turn === latest).map(subagentDockRow),
  );
}

function countLabel(count: number, noun: string) {
  return `${count} ${noun}${count === 1 ? "" : "s"}`;
}

/// The chip's count, following Orca's worker dock: all failures lead with the
/// failure count, a mixed roster names failures then total subagents, any live
/// work reads `N running` without settled rows diluting it, and an all-settled
/// roster reads `N subagents`.
export function workerDockSummary(rows: WorkerDockRow[]): WorkerDockSummary {
  const total = rows.length;
  const running = rows.filter((row) => row.state === "running").length;
  const failed = rows.filter((row) => row.glyph === "failed").length;
  const settled = total - running - failed;
  const spoken = [
    running ? `${running} running` : "",
    failed ? `${failed} failed` : "",
    settled ? `${settled} settled` : "",
  ]
    .filter(Boolean)
    .join(" · ");
  let label = "";
  if (total > 0) {
    if (failed === total) {
      label = `${failed} failed`;
    } else if (failed > 0) {
      label = `${failed} failed · ${countLabel(total, "subagent")}`;
    } else if (running > 0) {
      label = `${running} running`;
    } else {
      label = countLabel(total, "subagent");
    }
  }
  return {
    total,
    running,
    failed,
    settled,
    label,
    spoken,
    topGlyph: rows[0]?.glyph ?? "queued",
    latestTitle: rows[0]?.title ?? "",
  };
}

/// The pill's accessible name leads with the visible label, then the spoken
/// breakdown when it adds anything, then the latest row's title.
export function workerDockPillLabel(summary: WorkerDockSummary) {
  if (summary.total === 0) return "";
  const extra = summary.spoken
    .split(" · ")
    .filter((part) => part && !summary.label.includes(part))
    .join(" · ");
  const parts = [summary.label];
  if (extra) parts.push(extra);
  if (summary.latestTitle && summary.latestTitle !== summary.label) {
    parts.push(`Latest: ${summary.latestTitle}`);
  }
  return parts.join(". ");
}

/// One line under the row's title: a non-running state, the subagent's
/// detail, and where it runs. Plain running rows with no detail stay quiet.
export function workerDockRowDetail(row: WorkerDockRow) {
  return [
    row.state === "running" ? "" : row.stateLabel,
    row.detail ?? "",
    row.facts,
  ]
    .filter(Boolean)
    .join(" · ");
}

/// Running rows count up from the host's start stamp; settled rows show the
/// compact relative age the thread sidebar uses.
export function workerDockRowTime(row: WorkerDockRow, nowMs: number) {
  if (row.state === "running" && row.startedAt !== null) {
    return formatTurnDuration(Math.max(0, nowMs - row.startedAt) / 1000);
  }
  return formatRelativeTime(
    row.subagent.finished_at ?? row.subagent.started_at,
    nowMs,
  );
}

/// Background refreshes race: a poll that read the roster before a row
/// settled can land after the settle read. A row keeps its terminal state
/// for the same key, and a fresh run gets a new start stamp and key.
export function mergeSubagentRoster(
  current: Subagent[],
  next: Subagent[],
): Subagent[] {
  const settled = new Map<string, Subagent>();
  for (const entry of current) {
    if (workerDockState(entry.status) !== "running") {
      settled.set(subagentKey(entry), entry);
    }
  }
  if (settled.size === 0) return next;
  return next.map((entry) => {
    if (workerDockState(entry.status) !== "running") return entry;
    return settled.get(subagentKey(entry)) ?? entry;
  });
}
