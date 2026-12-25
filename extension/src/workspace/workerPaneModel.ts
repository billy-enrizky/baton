import type { Message, OrchestrationTask } from "./catalog";
import { formatTurnDuration } from "./turnStatus";
import type { WorkerDockGlyph } from "./workerDockModel";

/// The worker pane's state ladder over an orchestration task's host status.
/// Task statuses are `queued`, `running`, `completed`, `failed`, `cancelled`,
/// and `needs_input`; anything unknown settles to done so an older host never
/// paints a phantom clock.
export type WorkerPaneState =
  | "queued"
  | "running"
  | "done"
  | "failed"
  | "cancelled"
  | "needs_input";

export function workerPaneState(status: string): WorkerPaneState {
  switch (status.trim().toLowerCase()) {
    case "queued":
      return "queued";
    case "running":
      return "running";
    case "failed":
    case "error":
    case "errored":
      return "failed";
    case "cancelled":
    case "canceled":
      return "cancelled";
    case "needs_input":
      return "needs_input";
    default:
      return "done";
  }
}

export function workerPaneStateWord(state: WorkerPaneState): string {
  switch (state) {
    case "queued":
      return "Queued";
    case "running":
      return "Working";
    case "failed":
      return "Failed";
    case "cancelled":
      return "Cancelled";
    case "needs_input":
      return "Needs you";
    default:
      return "Done";
  }
}

export function workerPaneGlyph(state: WorkerPaneState): WorkerDockGlyph {
  if (state === "failed") return "failed";
  if (state === "running") return "running";
  if (state === "done") return "done";
  return "queued";
}

function stamp(value: string | null | undefined) {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export type WorkerElapsed = {
  label: string | null;
  counting: boolean;
};

/// The pane's timing line. A running task ticks from its start to the live
/// clock (`Working for 44s`), a settled one measures start to finish
/// (`Worked for 38s`). A queued task has no clock, and a missing stamp keeps
/// the plain `Working` word instead of guessing a duration.
export function workerElapsed(
  task: Pick<OrchestrationTask, "status" | "created_at" | "finished_at">,
  nowMs: number,
): WorkerElapsed {
  const state = workerPaneState(task.status);
  if (state === "queued") return { label: "Queued", counting: false };
  const started = stamp(task.created_at);
  const counting = state === "running";
  const end = counting ? nowMs : (stamp(task.finished_at) ?? (started ?? nowMs));
  if (started === null || !Number.isFinite(end)) {
    return { label: counting ? "Working" : null, counting };
  }
  const seconds = Math.max(0, end - started) / 1000;
  return counting
    ? { label: `Working for ${formatTurnDuration(seconds)}`, counting: true }
    : { label: `Worked for ${formatTurnDuration(seconds)}`, counting: false };
}

export type WorkerResult = {
  kind: "text" | "error" | "working";
  text: string;
};

/// The task's own result line: the recorded text, the recorded failure, or
/// the working word while the task has not settled. Nothing is shown for a
/// settled task that recorded neither text nor error, so the transcript is
/// the only story.
export function workerResult(task: OrchestrationTask): WorkerResult | null {
  const state = workerPaneState(task.status);
  if (state === "failed") {
    return {
      kind: "error",
      text: task.error?.trim() || task.text?.trim() || "The worker failed.",
    };
  }
  const text = task.text?.trim();
  if (text) return { kind: "text", text };
  if (state === "running" || state === "queued") {
    return { kind: "working", text: "Working..." };
  }
  return null;
}

function oneLine(text: string) {
  return text.replace(/\s+/g, " ").trim();
}

function clamp(text: string, limit: number) {
  return text.length > limit ? `${text.slice(0, limit - 1).trimEnd()}…` : text;
}

const ACTIVITY_ROLES = new Set(["tool", "shell"]);

/// The latest tool or shell row in the worker thread, collapsed to one line,
/// as the pane's quiet activity line. Diff and shell-output rows are output,
/// not activity, and user or assistant rows are the conversation itself.
export function workerActivityLine(messages: Message[]): string | null {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (!message || !ACTIVITY_ROLES.has(message.role)) continue;
    const line = oneLine(message.text);
    if (line) return clamp(line, 120);
  }
  return null;
}

/// Whether the latest tool or shell row is already the final visible message
/// in the worker transcript, so the pane does not print the same line twice
/// back to back.
export function workerActivityIsDuplicate(
  activity: string,
  messages: Message[],
): boolean {
  const last = messages[messages.length - 1];
  if (!last || !ACTIVITY_ROLES.has(last.role)) return false;
  return clamp(oneLine(last.text), 120) === activity;
}

/// Whether the task's recorded result already appears as the worker thread's
/// last assistant reply. A settled task whose orchestration `text` came from
/// the same turn should not print the same sentence twice.
export function workerResultIsDuplicate(
  text: string,
  messages: Message[],
): boolean {
  const wanted = oneLine(text);
  if (!wanted) return true;
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (!message || message.role !== "assistant") continue;
    return oneLine(message.text) === wanted;
  }
  return false;
}

export type WorkerStatusLine = {
  host: string;
  folder: string | null;
  branch: string | null;
  model: string;
};

export function workerStatusLine(task: OrchestrationTask): WorkerStatusLine {
  const folder = task.worktree_path
    ? task.worktree_path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || null
    : null;
  const model = [task.provider, task.model, task.reasoning_effort]
    .map((part) => (part ?? "").trim())
    .filter(Boolean)
    .join(" · ");
  return {
    host: "Local host",
    folder,
    branch: task.branch?.trim() || null,
    model: model || "Harness",
  };
}

/// The run's worker panes in plan order: only tasks with a real thread can
/// hold a transcript and a composer.
export function workerPaneTasks(tasks: OrchestrationTask[]): OrchestrationTask[] {
  return tasks.filter((task) => Boolean(task.thread_id));
}

export type WorkerFollowUpControl = {
  label: string;
  action: "send" | "queue";
  disabled: boolean;
  busy: boolean;
};

/// One primary button, like the main composer: send when the worker is idle,
/// queue while it works, a busy label while the request is in flight.
export function workerFollowUpControl(input: {
  prompt: string;
  sending: boolean;
  running: boolean;
}): WorkerFollowUpControl {
  const hasPrompt = input.prompt.trim().length > 0;
  if (input.sending) {
    return { label: "Starting...", action: input.running ? "queue" : "send", disabled: true, busy: true };
  }
  if (input.running) {
    return { label: "Queue prompt", action: "queue", disabled: !hasPrompt, busy: false };
  }
  return { label: "Send prompt", action: "send", disabled: !hasPrompt, busy: false };
}

export function workerPromptText(task: OrchestrationTask) {
  return oneLine(task.prompt ?? "");
}

export function workerTaskTitle(task: OrchestrationTask) {
  return task.title.trim() || "Untitled task";
}

export const WORKER_AUTO_CLOSE_GRACE_MS = 2 * 60_000;

export function formatWorkerCountdown(remainingMs: number): string {
  const clampedMs = Math.max(0, remainingMs);
  const totalSeconds = Math.ceil(clampedMs / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export type WorkerLifetimeState =
  | { kind: "kept"; label: null; remainingMs: null; shouldAutoClose: false }
  | { kind: "running"; label: string; remainingMs: null; shouldAutoClose: false }
  | {
      kind: "countdown";
      label: string;
      remainingMs: number;
      shouldAutoClose: boolean;
    };

/// Orca-parity worker pane lifetime banner state:
/// - Kept open: hides the auto-close text and button, never auto-closes.
/// - Running/queued or active follow-up turn: shows `Closes 2 min after finishing`.
/// - Settled temporary worker: counts down from the host's `auto_close.closes_at`
///   (falling back to `finished_at + 2 min`) as `Finished · closes in m:ss`.
export function workerLifetimeState(
  task: Pick<
    OrchestrationTask,
    "status" | "finished_at" | "keep_open" | "auto_close"
  >,
  nowMs: number,
  threadRunning = false,
): WorkerLifetimeState {
  if (task.keep_open || task.auto_close?.kept) {
    return { kind: "kept", label: null, remainingMs: null, shouldAutoClose: false };
  }
  const state = workerPaneState(task.status);
  if (threadRunning || state === "running" || state === "queued") {
    return {
      kind: "running",
      label: "Closes 2 min after finishing",
      remainingMs: null,
      shouldAutoClose: false,
    };
  }
  const explicitDeadline = stamp(task.auto_close?.closes_at);
  const finishedAt = stamp(task.finished_at);
  const closesAt =
    explicitDeadline ??
    (finishedAt !== null ? finishedAt + WORKER_AUTO_CLOSE_GRACE_MS : null);
  if (closesAt === null) {
    return { kind: "kept", label: null, remainingMs: null, shouldAutoClose: false };
  }
  const remainingMs = Math.max(0, closesAt - nowMs);
  return {
    kind: "countdown",
    label: `Finished · closes in ${formatWorkerCountdown(remainingMs)}`,
    remainingMs,
    shouldAutoClose: remainingMs <= 0,
  };
}
