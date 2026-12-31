import { describe, expect, it } from "bun:test";
import {
  INITIAL_SCHEDULE_ACTION,
  SCHEDULE_PAGE_KEY,
  beginScheduleAction,
  isScheduleActionCurrent,
  scheduleActionDone,
  scheduleActionFailed,
  scheduleActionRow,
} from "../src/workspace/scheduleAction";

const IDLE_ROW = {
  busy: false,
  action: null,
  error: null,
  retryAction: null,
};

describe("schedule action model", () => {
  it("starts with every schedule idle and no error", () => {
    expect(scheduleActionRow(INITIAL_SCHEDULE_ACTION, "s1")).toEqual(IDLE_ROW);
    expect(scheduleActionRow(INITIAL_SCHEDULE_ACTION, SCHEDULE_PAGE_KEY)).toEqual(
      IDLE_ROW,
    );
  });

  it("marks only the clicked schedule busy with its action", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(scheduleActionRow(first.state, "s1")).toEqual({
      busy: true,
      action: "pause",
      error: null,
      retryAction: null,
    });
    expect(scheduleActionRow(first.state, "s2")).toEqual(IDLE_ROW);
  });

  it("drops a repeat click on the schedule that is still working", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "remove");
    const again = beginScheduleAction(first.state, "s1", "pause");
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isScheduleActionCurrent(again.state, "s1", first.requestId!)).toBe(true);
  });

  it("starts another schedule while the first schedule is still working", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    const second = beginScheduleAction(first.state, "s2", "trigger");
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(scheduleActionRow(second.state, "s1").busy).toBe(true);
    expect(scheduleActionRow(second.state, "s2")).toMatchObject({
      busy: true,
      action: "trigger",
    });
  });

  it("starts a page action while a schedule action is still working", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    const page = beginScheduleAction(first.state, SCHEDULE_PAGE_KEY, "refresh");
    expect(page.started).toBe(true);
    expect(page.requestId).toBe(2);
    expect(scheduleActionRow(page.state, "s1").busy).toBe(true);
    expect(scheduleActionRow(page.state, SCHEDULE_PAGE_KEY)).toMatchObject({
      busy: true,
      action: "refresh",
    });
  });

  it("clears only the settled schedule's spinner", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    const second = beginScheduleAction(first.state, "s2", "remove");
    const settled = scheduleActionDone(second.state, "s1", first.requestId!);
    expect(scheduleActionRow(settled, "s1").busy).toBe(false);
    expect(scheduleActionRow(settled, "s2").busy).toBe(true);
  });

  it("shows a failure on the failed schedule only and remembers Try again", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    const second = beginScheduleAction(first.state, "s2", "trigger");
    const failed = scheduleActionFailed(
      second.state,
      "s1",
      first.requestId!,
      "pause",
      "The host is not reachable.",
    );
    expect(scheduleActionRow(failed, "s1")).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "pause",
    });
    expect(scheduleActionRow(failed, "s2")).toEqual({
      busy: true,
      action: "trigger",
      error: null,
      retryAction: null,
    });
  });

  it("keeps another schedule's failure when a schedule starts its own action", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "remove");
    const failed = scheduleActionFailed(
      first.state,
      "s1",
      first.requestId!,
      "remove",
      "The host is not reachable.",
    );
    const other = beginScheduleAction(failed, "s2", "pause");
    expect(other.started).toBe(true);
    expect(scheduleActionRow(other.state, "s1")).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "remove",
    });
    expect(scheduleActionRow(other.state, "s2")).toMatchObject({
      busy: true,
      action: "pause",
      error: null,
    });
  });

  it("keeps a failure on each schedule when both fail", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "pause");
    const second = beginScheduleAction(first.state, "s2", "trigger");
    const firstFailed = scheduleActionFailed(
      second.state,
      "s1",
      first.requestId!,
      "pause",
      "first failed",
    );
    const bothFailed = scheduleActionFailed(
      firstFailed,
      "s2",
      second.requestId!,
      "trigger",
      "second failed",
    );
    expect(scheduleActionRow(bothFailed, "s1").error).toBe("first failed");
    expect(scheduleActionRow(bothFailed, "s1").retryAction).toBe("pause");
    expect(scheduleActionRow(bothFailed, "s2").error).toBe("second failed");
    expect(scheduleActionRow(bothFailed, "s2").retryAction).toBe("trigger");
    const retried = beginScheduleAction(bothFailed, "s1", "pause");
    expect(scheduleActionRow(retried.state, "s1").error).toBeNull();
    expect(scheduleActionRow(retried.state, "s2").error).toBe("second failed");
  });

  it("drops a stale reply before it clears the newer spinner or sets an error", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "runs");
    const failed = scheduleActionFailed(
      first.state,
      "s1",
      first.requestId!,
      "runs",
      "old failure",
    );
    const retry = beginScheduleAction(failed, "s1", "runs");
    expect(retry.requestId).toBe(2);
    expect(scheduleActionDone(retry.state, "s1", 1)).toBe(retry.state);
    expect(
      scheduleActionFailed(retry.state, "s1", 1, "runs", "old failure"),
    ).toBe(retry.state);
    expect(scheduleActionRow(retry.state, "s1")).toEqual({
      busy: true,
      action: "runs",
      error: null,
      retryAction: null,
    });
  });

  it("clears the old failure when the schedule is retried", () => {
    const first = beginScheduleAction(INITIAL_SCHEDULE_ACTION, "s1", "resume");
    const failed = scheduleActionFailed(
      first.state,
      "s1",
      first.requestId!,
      "resume",
      "host failure",
    );
    const retry = beginScheduleAction(failed, "s1", "resume");
    expect(retry.requestId).toBe(2);
    expect(scheduleActionRow(retry.state, "s1")).toEqual({
      busy: true,
      action: "resume",
      error: null,
      retryAction: null,
    });
  });

  it("ignores replies for a key that has no request in flight", () => {
    const done = scheduleActionDone(INITIAL_SCHEDULE_ACTION, "s1", 1);
    expect(done).toBe(INITIAL_SCHEDULE_ACTION);
    const failed = scheduleActionFailed(
      INITIAL_SCHEDULE_ACTION,
      "s1",
      1,
      "pause",
      "late failure",
    );
    expect(failed).toBe(INITIAL_SCHEDULE_ACTION);
    expect(isScheduleActionCurrent(INITIAL_SCHEDULE_ACTION, "s1", 1)).toBe(false);
  });
});
