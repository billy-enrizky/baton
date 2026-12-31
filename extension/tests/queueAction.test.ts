import { describe, expect, it } from "bun:test";
import {
  INITIAL_QUEUE_ACTION,
  QUEUE_PAGE_KEY,
  beginQueueAction,
  isQueueActionCurrent,
  queueActionDone,
  queueActionFailed,
  queueActionRow,
  queueEntryKey,
} from "../src/workspace/queueAction";

const IDLE_ROW = {
  busy: false,
  action: null,
  error: null,
  retryAction: null,
};

describe("queue action model", () => {
  it("starts with the queue page and every entry idle and no error", () => {
    expect(queueActionRow(INITIAL_QUEUE_ACTION, QUEUE_PAGE_KEY)).toEqual(IDLE_ROW);
    expect(queueActionRow(INITIAL_QUEUE_ACTION, queueEntryKey(7))).toEqual(IDLE_ROW);
    expect(QUEUE_PAGE_KEY).not.toBe(queueEntryKey(0));
  });

  it("marks only the clicked entry busy with its action", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(queueActionRow(first.state, queueEntryKey(1))).toEqual({
      busy: true,
      action: "delete",
      error: null,
      retryAction: null,
    });
    expect(queueActionRow(first.state, queueEntryKey(2))).toEqual(IDLE_ROW);
    expect(queueActionRow(first.state, QUEUE_PAGE_KEY)).toEqual(IDLE_ROW);
  });

  it("drops a repeat click on the entry that is still working", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const again = beginQueueAction(first.state, queueEntryKey(1), "edit");
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isQueueActionCurrent(again.state, queueEntryKey(1), first.requestId!)).toBe(true);
  });

  it("starts another entry while the first entry is still working", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const second = beginQueueAction(first.state, queueEntryKey(2), "edit");
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(queueActionRow(second.state, queueEntryKey(1)).busy).toBe(true);
    expect(queueActionRow(second.state, queueEntryKey(2))).toMatchObject({
      busy: true,
      action: "edit",
    });
  });

  it("starts Clear queue while an entry is deleting and a delete while Clear queue is working", () => {
    const deleting = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const clearing = beginQueueAction(deleting.state, QUEUE_PAGE_KEY, "clear");
    expect(clearing.started).toBe(true);
    expect(queueActionRow(clearing.state, queueEntryKey(1)).busy).toBe(true);
    expect(queueActionRow(clearing.state, QUEUE_PAGE_KEY)).toMatchObject({
      busy: true,
      action: "clear",
    });
    const otherDelete = beginQueueAction(clearing.state, queueEntryKey(2), "delete");
    expect(otherDelete.started).toBe(true);
    expect(queueActionRow(otherDelete.state, QUEUE_PAGE_KEY).busy).toBe(true);
  });

  it("clears only the settled entry's spinner", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const second = beginQueueAction(first.state, queueEntryKey(2), "edit");
    const settled = queueActionDone(second.state, queueEntryKey(1), first.requestId!);
    expect(queueActionRow(settled, queueEntryKey(1)).busy).toBe(false);
    expect(queueActionRow(settled, queueEntryKey(2)).busy).toBe(true);
    const page = beginQueueAction(settled, QUEUE_PAGE_KEY, "clear");
    const pageSettled = queueActionDone(page.state, QUEUE_PAGE_KEY, page.requestId!);
    expect(queueActionRow(pageSettled, QUEUE_PAGE_KEY)).toEqual(IDLE_ROW);
    expect(queueActionRow(pageSettled, queueEntryKey(2)).busy).toBe(true);
  });

  it("shows a failure on the failed entry only and remembers Try again", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const second = beginQueueAction(first.state, queueEntryKey(2), "edit");
    const failed = queueActionFailed(
      second.state,
      queueEntryKey(1),
      first.requestId!,
      "delete",
      "The host is not reachable.",
    );
    expect(queueActionRow(failed, queueEntryKey(1))).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "delete",
    });
    expect(queueActionRow(failed, queueEntryKey(2))).toEqual({
      busy: true,
      action: "edit",
      error: null,
      retryAction: null,
    });
  });

  it("keeps a failed save replaying save and a failed remove replaying remove", () => {
    const editing = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(4), "edit");
    const failedEdit = queueActionFailed(
      editing.state,
      queueEntryKey(4),
      editing.requestId!,
      "edit",
      "save failed",
    );
    expect(queueActionRow(failedEdit, queueEntryKey(4)).retryAction).toBe("edit");
    const deleting = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(5), "delete");
    const failedDelete = queueActionFailed(
      deleting.state,
      queueEntryKey(5),
      deleting.requestId!,
      "delete",
      "delete failed",
    );
    expect(queueActionRow(failedDelete, queueEntryKey(5)).retryAction).toBe("delete");
  });

  it("keeps another entry's failure when an entry starts its own action", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const failed = queueActionFailed(
      first.state,
      queueEntryKey(1),
      first.requestId!,
      "delete",
      "The host is not reachable.",
    );
    const other = beginQueueAction(failed, queueEntryKey(2), "edit");
    expect(other.started).toBe(true);
    expect(queueActionRow(other.state, queueEntryKey(1))).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "delete",
    });
    expect(queueActionRow(other.state, queueEntryKey(2))).toMatchObject({
      busy: true,
      action: "edit",
      error: null,
    });
  });

  it("keeps a failure on each entry when both fail", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const second = beginQueueAction(first.state, queueEntryKey(2), "edit");
    const firstFailed = queueActionFailed(
      second.state,
      queueEntryKey(1),
      first.requestId!,
      "delete",
      "first failed",
    );
    const bothFailed = queueActionFailed(
      firstFailed,
      queueEntryKey(2),
      second.requestId!,
      "edit",
      "second failed",
    );
    expect(queueActionRow(bothFailed, queueEntryKey(1)).error).toBe("first failed");
    expect(queueActionRow(bothFailed, queueEntryKey(1)).retryAction).toBe("delete");
    expect(queueActionRow(bothFailed, queueEntryKey(2)).error).toBe("second failed");
    expect(queueActionRow(bothFailed, queueEntryKey(2)).retryAction).toBe("edit");
    const retried = beginQueueAction(bothFailed, queueEntryKey(1), "delete");
    expect(queueActionRow(retried.state, queueEntryKey(1)).error).toBeNull();
    expect(queueActionRow(retried.state, queueEntryKey(2)).error).toBe("second failed");
  });

  it("drops a stale reply before it clears the newer spinner or sets an error", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "delete");
    const failed = queueActionFailed(
      first.state,
      queueEntryKey(1),
      first.requestId!,
      "delete",
      "old failure",
    );
    const retry = beginQueueAction(failed, queueEntryKey(1), "delete");
    expect(retry.requestId).toBe(2);
    expect(queueActionDone(retry.state, queueEntryKey(1), 1)).toBe(retry.state);
    expect(
      queueActionFailed(retry.state, queueEntryKey(1), 1, "delete", "old failure"),
    ).toBe(retry.state);
    expect(queueActionRow(retry.state, queueEntryKey(1))).toEqual({
      busy: true,
      action: "delete",
      error: null,
      retryAction: null,
    });
  });

  it("clears the old failure when the entry is retried", () => {
    const first = beginQueueAction(INITIAL_QUEUE_ACTION, queueEntryKey(1), "edit");
    const failed = queueActionFailed(
      first.state,
      queueEntryKey(1),
      first.requestId!,
      "edit",
      "host failure",
    );
    const retry = beginQueueAction(failed, queueEntryKey(1), "edit");
    expect(retry.requestId).toBe(2);
    expect(queueActionRow(retry.state, queueEntryKey(1))).toEqual({
      busy: true,
      action: "edit",
      error: null,
      retryAction: null,
    });
  });

  it("ignores replies for a key that has no request in flight", () => {
    const done = queueActionDone(INITIAL_QUEUE_ACTION, queueEntryKey(1), 1);
    expect(done).toBe(INITIAL_QUEUE_ACTION);
    const failed = queueActionFailed(
      INITIAL_QUEUE_ACTION,
      queueEntryKey(1),
      1,
      "delete",
      "late failure",
    );
    expect(failed).toBe(INITIAL_QUEUE_ACTION);
    expect(isQueueActionCurrent(INITIAL_QUEUE_ACTION, queueEntryKey(1), 1)).toBe(false);
    const pageDone = queueActionDone(INITIAL_QUEUE_ACTION, QUEUE_PAGE_KEY, 1);
    expect(pageDone).toBe(INITIAL_QUEUE_ACTION);
  });
});
