import type { Message, Subagent } from "./catalog";
import { formatTurnDuration } from "./turnStatus";
import {
  subagentDockRow,
  type WorkerDockGlyph,
  type WorkerDockRow,
  type WorkerDockState,
} from "./workerDockModel";

export type TurnSubagentRun = {
  turn: number;
  rows: WorkerDockRow[];
};

export type SubagentRunSummary = {
  total: number;
  working: number;
  failed: number;
  stopped: number;
  unexpected: number;
  done: number;
  headline: string;
  verdict: string;
  verdictState: WorkerDockState;
  alert: string | null;
  alertState: WorkerDockState | null;
  glyph: WorkerDockGlyph;
  durationSeconds: number | null;
};

export type SubagentRunItem =
  | { kind: "message"; message: Message }
  | { kind: "run"; run: TurnSubagentRun };

export type SubagentRunName = {
  kind: string | null;
  name: string | null;
};

const SETTLED_PRECEDENCE: WorkerDockState[] = [
  "failed",
  "stopped",
  "unexpected",
  "done",
];

const ADVERSE_PRECEDENCE: WorkerDockState[] = ["failed", "stopped", "unexpected"];

const STATE_WORDS: Record<WorkerDockState, string> = {
  running: "working",
  done: "completed",
  failed: "failed",
  stopped: "stopped",
  unexpected: "status unavailable",
};

const RUN_STATE_WORDS: Record<Exclude<WorkerDockState, "done">, string> = {
  running: "Working",
  failed: "Failed",
  stopped: "Stopped",
  unexpected: "Status unavailable",
};

function countLabel(count: number, singular: string, plural = `${singular}s`) {
  return `${count} ${count === 1 ? singular : plural}`;
}

function stamp(value: string | null | undefined) {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

/// The current thread's subagents grouped by turn, in the order the work ran.
/// The transcript reads the same host rows as the worker dock, so a reload
/// shows the same inline rows.
export function turnSubagentRuns(
  subagents: Subagent[],
  threadId: string,
): TurnSubagentRun[] {
  const byTurn = new Map<number, WorkerDockRow[]>();
  for (const entry of subagents) {
    if (entry.thread_id !== threadId) continue;
    const rows = byTurn.get(entry.turn) ?? [];
    rows.push(subagentDockRow(entry));
    byTurn.set(entry.turn, rows);
  }
  return [...byTurn.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([turn, rows]) => ({
      turn,
      rows: rows.sort((a, b) => {
        const left = a.startedAt ?? Number.POSITIVE_INFINITY;
        const right = b.startedAt ?? Number.POSITIVE_INFINITY;
        return left - right || a.key.localeCompare(b.key);
      }),
    }));
}

/// How long the group worked: the union of each child's run, so overlapping
/// children count once. Unknown when any child lacks a start or a settled
/// finish, because a guessed span would misstate the work.
export function subagentRunDuration(
  rows: WorkerDockRow[],
  nowMs: number,
): number | null {
  if (rows.length === 0) return null;
  const spans: [number, number][] = [];
  for (const row of rows) {
    if (row.startedAt === null) return null;
    if (row.state === "running") {
      spans.push([row.startedAt, Math.max(row.startedAt, nowMs)]);
      continue;
    }
    const finish = stamp(row.subagent.finished_at);
    if (finish === null) return null;
    spans.push([row.startedAt, Math.max(row.startedAt, finish)]);
  }
  spans.sort((a, b) => a[0] - b[0]);
  let covered = 0;
  let reach = Number.NEGATIVE_INFINITY;
  for (const [start, end] of spans) {
    covered += Math.max(0, end - Math.max(start, reach));
    reach = Math.max(reach, end);
  }
  return covered / 1000;
}

function runStateCount(
  state: WorkerDockState,
  count: number,
  total: number,
): string {
  if (state === "done") return "completed";
  if (state === "unexpected" && total > 1) {
    return `${count} with status unavailable`;
  }
  const word = STATE_WORDS[state];
  return total <= 1 ? word : `${count} ${word}`;
}

/// Orca's subagent group header: "Kicked off 2 subagents · 1 working" while
/// anyone works, "Ran 2 subagents · completed" once all settle, an adverse
/// count beside the working count, and the group's measured run length.
export function subagentRunSummary(
  rows: WorkerDockRow[],
  nowMs: number,
): SubagentRunSummary {
  const counts: Record<WorkerDockState, number> = {
    running: 0,
    done: 0,
    failed: 0,
    stopped: 0,
    unexpected: 0,
  };
  for (const row of rows) counts[row.state] += 1;
  const total = rows.length;
  const working = counts.running;
  const headline =
    working > 0
      ? `Kicked off ${countLabel(total, "subagent")}`
      : `Ran ${countLabel(total, "subagent")}`;
  const verdictState: WorkerDockState =
    working > 0
      ? "running"
      : (SETTLED_PRECEDENCE.find((state) => counts[state] > 0) ?? "done");
  const verdict = runStateCount(verdictState, counts[verdictState], total);
  const alertState =
    working > 0
      ? (ADVERSE_PRECEDENCE.find((state) => counts[state] > 0) ?? null)
      : null;
  const alert = alertState ? runStateCount(alertState, counts[alertState], total) : null;
  const glyph: WorkerDockGlyph =
    working > 0
      ? "running"
      : verdictState === "failed" || verdictState === "unexpected"
        ? "failed"
        : verdictState === "stopped"
          ? "queued"
          : "done";
  return {
    total,
    working,
    failed: counts.failed,
    stopped: counts.stopped,
    unexpected: counts.unexpected,
    done: counts.done,
    headline,
    verdict,
    verdictState,
    alert,
    alertState,
    glyph,
    durationSeconds: subagentRunDuration(rows, nowMs),
  };
}

/// A lone row says "Subagent" because nothing else names the kind; inside a
/// group the kind appears only when the name is the placeholder `subagent`
/// or `subagent N`, the same rule Orca uses.
export function subagentRunName(name: string): SubagentRunName {
  const trimmed = name.trim();
  if (!trimmed) return { kind: "Subagent", name: null };
  const given = trimmed.replace(/^subagent(?=\s+\d+$|$)/i, "").trim();
  if (given === trimmed) return { kind: null, name: trimmed };
  return { kind: "Subagent", name: given || null };
}

/// A row's state in words, hidden once completed because the finished row
/// already reads as settled.
export function subagentRunStateWord(row: WorkerDockRow): string | null {
  return row.state === "done" ? null : RUN_STATE_WORDS[row.state];
}

/// Running rows count up to now; settled rows show how long the child ran.
export function subagentRunRowTime(
  row: WorkerDockRow,
  nowMs: number,
): string | null {
  if (row.startedAt === null) return null;
  if (row.state === "running") {
    return formatTurnDuration(Math.max(0, nowMs - row.startedAt) / 1000);
  }
  const finish = stamp(row.subagent.finished_at);
  if (finish === null) return null;
  return formatTurnDuration(Math.max(0, finish - row.startedAt) / 1000);
}

/// Splice each turn's subagent run into the transcript after that turn's
/// first user prompt, before its reply and work rows. A turn with no user
/// row (an imported or steered thread) puts the run before its first row,
/// and a turn with no rows yet appends at the end.
export function mergeTranscriptRuns(
  messages: Message[],
  runs: TurnSubagentRun[],
): SubagentRunItem[] {
  const after = new Map<number, TurnSubagentRun[]>();
  const before = new Map<number, TurnSubagentRun[]>();
  const orphans: TurnSubagentRun[] = [];
  for (const run of [...runs].sort((a, b) => a.turn - b.turn)) {
    if (run.rows.length === 0) continue;
    const prompt = messages.findIndex(
      (message) => message.turn === run.turn && message.role === "user",
    );
    if (prompt !== -1) {
      const list = after.get(prompt) ?? [];
      list.push(run);
      after.set(prompt, list);
      continue;
    }
    const first = messages.findIndex((message) => message.turn === run.turn);
    if (first !== -1) {
      const list = before.get(first) ?? [];
      list.push(run);
      before.set(first, list);
      continue;
    }
    orphans.push(run);
  }
  const items: SubagentRunItem[] = [];
  messages.forEach((message, index) => {
    for (const run of before.get(index) ?? []) items.push({ kind: "run", run });
    items.push({ kind: "message", message });
    for (const run of after.get(index) ?? []) items.push({ kind: "run", run });
  });
  for (const run of orphans) items.push({ kind: "run", run });
  return items;
}
