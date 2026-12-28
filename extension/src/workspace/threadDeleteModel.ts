import type { ThreadSummary } from "./catalog";

export const THREAD_DELETE_BODY =
  "This permanently deletes the thread and its transcript, checkpoints, queue, and saved side chats. Workspace files stay on disk. This cannot be undone.";

export const THREAD_DELETE_RUNNING_WARNING =
  "A turn is running. Confirming stops it before deleting.";

export type ThreadDeleteBusy = "stopping" | "deleting" | null;

export type ThreadDeleteTarget = {
  id: string;
  title: string;
  project: string;
  running: boolean;
};

export function threadDeleteTitle(title: string): string {
  const clean = title.trim() || "Untitled thread";
  return `Delete thread "${clean}"?`;
}

export function shortThreadId(id: string): string {
  return id.length > 8 ? id.slice(0, 8) : id;
}

export function deleteButtonLabel(busy: ThreadDeleteBusy): string {
  if (busy === "stopping") return "Stopping turn...";
  if (busy === "deleting") return "Deleting...";
  return "Delete thread";
}

export function errorText(caught: unknown): string {
  return caught instanceof Error ? caught.message : String(caught);
}

export function isThreadGoneError(message: string): boolean {
  return /no thread matches/i.test(message);
}

/// The sidebar neighbor a delete falls back to: the next live thread, then
/// the previous one, then none so the caller opens a fresh draft.
export function neighborThreadAfterDelete(
  threads: readonly ThreadSummary[],
  deletedIds: readonly string[],
  targetId: string,
): ThreadSummary | null {
  const deleted = new Set(deletedIds);
  const live = (entry: ThreadSummary | undefined): entry is ThreadSummary =>
    entry !== undefined && !entry.archived && !deleted.has(entry.id);
  const index = threads.findIndex((entry) => entry.id === targetId);
  if (index < 0) return threads.find(live) ?? null;
  for (let cursor = index + 1; cursor < threads.length; cursor += 1) {
    const entry = threads[cursor];
    if (live(entry)) return entry;
  }
  for (let cursor = index - 1; cursor >= 0; cursor -= 1) {
    const entry = threads[cursor];
    if (live(entry)) return entry;
  }
  return null;
}

export type AwaitIdleOutcome = "idle" | "gone" | "timeout";

/// Polls the thread list after an interrupt until the target has no running
/// turn, has disappeared, or the bounded wait expires.
export async function awaitThreadIdle(
  fetchThreads: () => Promise<readonly ThreadSummary[]>,
  threadId: string,
  options: {
    timeoutMs?: number;
    intervalMs?: number;
    now?: () => number;
    sleep?: (ms: number) => Promise<void>;
  } = {},
): Promise<AwaitIdleOutcome> {
  const timeoutMs = options.timeoutMs ?? 15000;
  const intervalMs = options.intervalMs ?? 250;
  const now = options.now ?? Date.now;
  const sleep =
    options.sleep ??
    ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const deadline = now() + timeoutMs;
  for (;;) {
    const threads = await fetchThreads();
    const target = threads.find((entry) => entry.id === threadId);
    if (!target) return "gone";
    if (target.running_turns === 0) return "idle";
    if (now() >= deadline) return "timeout";
    await sleep(Math.min(intervalMs, Math.max(0, deadline - now())));
  }
}
