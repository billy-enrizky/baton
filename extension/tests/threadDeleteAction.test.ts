import { describe, expect, test } from "bun:test";
import type { ThreadSummary } from "../src/workspace/catalog";
import {
  INITIAL_THREAD_DELETE,
  beginThreadDelete,
  cancelThreadDelete,
  isThreadDeleteBusy,
  isThreadDeleteCurrent,
  openThreadDelete,
  threadDeleteDone,
  threadDeleteFailed,
  threadDeleteGone,
  threadDeleteStoppingDone,
  threadDeleteView,
} from "../src/workspace/threadDeleteAction";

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

describe("thread delete dialog state machine", () => {
  test("starts closed with no target, error, or busy state", () => {
    expect(threadDeleteView(INITIAL_THREAD_DELETE)).toEqual({
      open: false,
      busy: null,
      error: null,
    });
    expect(isThreadDeleteBusy(INITIAL_THREAD_DELETE)).toBe(false);
  });

  test("opens the dialog on one target and clears any earlier error", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    expect(opened.phase).toBe("confirm");
    expect(opened.target?.id).toBe("t1");
    expect(threadDeleteView(opened)).toEqual({ open: true, busy: null, error: null });

    const failed = threadDeleteFailed(
      beginThreadDelete(opened, false).state,
      beginThreadDelete(opened, false).requestId!,
      "cannot delete thread",
    );
    const reopened = openThreadDelete(failed, summary("t2"));
    expect(reopened.phase).toBe("confirm");
    expect(reopened.target?.id).toBe("t2");
    expect(reopened.error).toBeNull();
  });

  test("cancel closes an idle dialog and is a no-op while already closed", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const closed = cancelThreadDelete(opened);
    expect(closed.phase).toBe("closed");
    expect(closed.target).toBeNull();
    expect(closed.error).toBeNull();
    expect(cancelThreadDelete(closed)).toBe(closed);
  });

  test("confirm starts stopping for a running thread and deleting for an idle one", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1", { running_turns: 1 }));
    const running = beginThreadDelete(opened, true);
    expect(running.started).toBe(true);
    expect(running.requestId).toBe(1);
    expect(running.state.phase).toBe("stopping");
    expect(threadDeleteView(running.state)).toEqual({
      open: true,
      busy: "stopping",
      error: null,
    });

    const idle = beginThreadDelete(opened, false);
    expect(idle.started).toBe(true);
    expect(idle.requestId).toBe(1);
    expect(idle.state.phase).toBe("deleting");
    expect(threadDeleteView(idle.state).busy).toBe("deleting");
  });

  test("drops a repeat confirm while the delete is in flight", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const first = beginThreadDelete(opened, false);
    const again = beginThreadDelete(first.state, false);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(first.state.requestId).toBe(1);
    expect(isThreadDeleteCurrent(again.state, 1)).toBe(true);
  });

  test("ignores cancel and opening another target while the delete is in flight", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const stopping = beginThreadDelete(opened, true).state;
    expect(cancelThreadDelete(stopping)).toBe(stopping);
    expect(openThreadDelete(stopping, summary("t2"))).toBe(stopping);
    expect(stopping.target?.id).toBe("t1");

    const deleting = threadDeleteStoppingDone(stopping, 1);
    expect(cancelThreadDelete(deleting)).toBe(deleting);
    expect(openThreadDelete(deleting, summary("t2"))).toBe(deleting);
  });

  test("only the current confirm run advances, closes, or fails the dialog", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const first = beginThreadDelete(opened, true);
    expect(threadDeleteStoppingDone(first.state, first.requestId! + 1)).toBe(first.state);
    expect(threadDeleteDone(first.state, first.requestId! + 1)).toBe(first.state);
    expect(threadDeleteGone(first.state, first.requestId! + 1)).toBe(first.state);
    expect(threadDeleteFailed(first.state, first.requestId! + 1, "stale")).toBe(first.state);

    const deleting = threadDeleteStoppingDone(first.state, first.requestId!);
    expect(deleting.phase).toBe("deleting");
    expect(isThreadDeleteCurrent(deleting, first.requestId!)).toBe(true);
    expect(threadDeleteDone(deleting, first.requestId! + 1)).toBe(deleting);
    expect(threadDeleteFailed(deleting, first.requestId! + 1, "stale")).toBe(deleting);

    const closed = threadDeleteDone(deleting, first.requestId!);
    expect(closed.phase).toBe("closed");
    expect(closed.target).toBeNull();
    expect(isThreadDeleteCurrent(closed, first.requestId!)).toBe(false);
    expect(threadDeleteDone(closed, first.requestId!)).toBe(closed);
  });

  test("a thread already gone closes the dialog like a successful delete", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const run = beginThreadDelete(opened, true);
    const closed = threadDeleteGone(run.state, run.requestId!);
    expect(closed.phase).toBe("closed");
    expect(closed.target).toBeNull();
    expect(closed.error).toBeNull();
  });

  test("a failed run keeps the dialog open on the same target and clears busy", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const run = beginThreadDelete(opened, true);
    const failed = threadDeleteFailed(
      run.state,
      run.requestId!,
      "The turn did not stop in time. Wait a moment and try again.",
    );
    expect(failed.phase).toBe("error");
    expect(failed.target?.id).toBe("t1");
    expect(failed.requestId).toBe(run.requestId!);
    expect(threadDeleteView(failed)).toEqual({
      open: true,
      busy: null,
      error: "The turn did not stop in time. Wait a moment and try again.",
    });
    expect(isThreadDeleteBusy(failed)).toBe(false);
    expect(isThreadDeleteCurrent(failed, run.requestId!)).toBe(false);
    expect(threadDeleteDone(failed, run.requestId!)).toBe(failed);
  });

  test("retry from the error phase advances the request id and clears the error", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const first = beginThreadDelete(opened, true);
    const failed = threadDeleteFailed(first.state, first.requestId!, "Baton Helper is not responding.");
    expect(failed.phase).toBe("error");
    const retry = beginThreadDelete(failed, false);
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(retry.state.phase).toBe("deleting");
    expect(retry.state.error).toBeNull();
    expect(retry.state.target?.id).toBe("t1");
    expect(isThreadDeleteCurrent(failed, retry.requestId!)).toBe(false);
    expect(isThreadDeleteCurrent(retry.state, retry.requestId!)).toBe(true);
    expect(isThreadDeleteCurrent(retry.state, first.requestId!)).toBe(false);
    expect(threadDeleteStoppingDone(retry.state, first.requestId!)).toBe(retry.state);
    expect(threadDeleteDone(retry.state, first.requestId!)).toBe(retry.state);
    expect(threadDeleteGone(retry.state, first.requestId!)).toBe(retry.state);
    expect(threadDeleteFailed(retry.state, first.requestId!, "late")).toBe(retry.state);
  });

  test("the error stays until the user retries or cancels", () => {
    const opened = openThreadDelete(INITIAL_THREAD_DELETE, summary("t1"));
    const first = beginThreadDelete(opened, true);
    const failed = threadDeleteFailed(first.state, first.requestId!, "Error: native host timed out");
    expect(threadDeleteView(failed)).toEqual({
      open: true,
      busy: null,
      error: "Error: native host timed out",
    });
    expect(threadDeleteStoppingDone(failed, first.requestId!)).toBe(failed);
    expect(threadDeleteDone(failed, first.requestId!)).toBe(failed);
    expect(threadDeleteGone(failed, first.requestId!)).toBe(failed);
    expect(threadDeleteFailed(failed, first.requestId!, "stale")).toBe(failed);
    const retried = beginThreadDelete(failed, false);
    expect(retried.state.error).toBeNull();
    const cancelled = cancelThreadDelete(failed);
    expect(cancelled.phase).toBe("closed");
    expect(cancelled.error).toBeNull();
  });

  test("a confirm on a closed dialog is refused", () => {
    const closed = INITIAL_THREAD_DELETE;
    const attempt = beginThreadDelete(closed, false);
    expect(attempt.started).toBe(false);
    expect(attempt.requestId).toBeNull();
    expect(attempt.state).toBe(closed);
  });
});
