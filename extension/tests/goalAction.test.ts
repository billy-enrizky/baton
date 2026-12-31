import { describe, expect, it } from "bun:test";
import {
  INITIAL_GOAL_ACTION,
  beginGoalAction,
  goalActionDone,
  goalActionFailed,
  goalActionRow,
  isGoalActionCurrent,
} from "../src/workspace/goalAction";

describe("goal action model", () => {
  it("starts with every thread idle and no error", () => {
    expect(goalActionRow(INITIAL_GOAL_ACTION, "t1")).toEqual({
      busy: false,
      action: null,
      error: null,
      retryAction: null,
      retryObjective: null,
    });
  });

  it("marks only the clicked thread busy with its action", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "pause");
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(goalActionRow(first.state, "t1")).toEqual({
      busy: true,
      action: "pause",
      error: null,
      retryAction: null,
      retryObjective: null,
    });
    expect(goalActionRow(first.state, "t2")).toEqual({
      busy: false,
      action: null,
      error: null,
      retryAction: null,
      retryObjective: null,
    });
  });

  it("drops a repeat click on the thread that is still working", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "clear");
    const again = beginGoalAction(first.state, "t1", "pause");
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isGoalActionCurrent(again.state, "t1", first.requestId!)).toBe(true);
  });

  it("starts another thread while the first thread is still working", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "pause");
    const second = beginGoalAction(first.state, "t2", "resume");
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(goalActionRow(second.state, "t1").busy).toBe(true);
    expect(goalActionRow(second.state, "t2")).toMatchObject({
      busy: true,
      action: "resume",
    });
  });

  it("clears only the settled thread's spinner", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "pause");
    const second = beginGoalAction(first.state, "t2", "clear");
    const settled = goalActionDone(second.state, "t1", first.requestId!);
    expect(goalActionRow(settled, "t1").busy).toBe(false);
    expect(goalActionRow(settled, "t2").busy).toBe(true);
  });

  it("shows a failure on the failed thread only and remembers Try again", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "set");
    const second = beginGoalAction(first.state, "t2", "pause");
    const failed = goalActionFailed(
      second.state,
      "t1",
      first.requestId!,
      "set",
      "Ship the release",
      "The host is not reachable.",
    );
    expect(goalActionRow(failed, "t1")).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "set",
      retryObjective: "Ship the release",
    });
    expect(goalActionRow(failed, "t2")).toEqual({
      busy: true,
      action: "pause",
      error: null,
      retryAction: null,
      retryObjective: null,
    });
  });

  it("drops a stale reply before it clears the newer spinner or sets an error", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "pause");
    const failed = goalActionFailed(
      first.state,
      "t1",
      first.requestId!,
      "pause",
      null,
      "old failure",
    );
    const retry = beginGoalAction(failed, "t1", "resume");
    expect(retry.requestId).toBe(2);
    expect(goalActionDone(retry.state, "t1", 1)).toBe(retry.state);
    expect(
      goalActionFailed(retry.state, "t1", 1, "pause", null, "old failure"),
    ).toBe(retry.state);
    expect(goalActionRow(retry.state, "t1")).toEqual({
      busy: true,
      action: "resume",
      error: null,
      retryAction: null,
      retryObjective: null,
    });
  });

  it("clears the old failure when the thread is retried", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "clear");
    const failed = goalActionFailed(
      first.state,
      "t1",
      first.requestId!,
      "clear",
      null,
      "host failure",
    );
    const retry = beginGoalAction(failed, "t1", "clear");
    expect(retry.requestId).toBe(2);
    expect(goalActionRow(retry.state, "t1")).toEqual({
      busy: true,
      action: "clear",
      error: null,
      retryAction: null,
      retryObjective: null,
    });
  });

  it("keeps another thread's failure when a thread starts its own action", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "set");
    const failed = goalActionFailed(
      first.state,
      "t1",
      first.requestId!,
      "set",
      "Ship the release",
      "The host is not reachable.",
    );
    const other = beginGoalAction(failed, "t2", "pause");
    expect(other.started).toBe(true);
    expect(goalActionRow(other.state, "t1")).toEqual({
      busy: false,
      action: null,
      error: "The host is not reachable.",
      retryAction: "set",
      retryObjective: "Ship the release",
    });
    expect(goalActionRow(other.state, "t2")).toMatchObject({
      busy: true,
      action: "pause",
      error: null,
    });
  });

  it("keeps a failure on each thread when both threads fail", () => {
    const first = beginGoalAction(INITIAL_GOAL_ACTION, "t1", "pause");
    const second = beginGoalAction(first.state, "t2", "clear");
    const firstFailed = goalActionFailed(
      second.state,
      "t1",
      first.requestId!,
      "pause",
      null,
      "first failed",
    );
    const bothFailed = goalActionFailed(
      firstFailed,
      "t2",
      second.requestId!,
      "clear",
      null,
      "second failed",
    );
    expect(goalActionRow(bothFailed, "t1").error).toBe("first failed");
    expect(goalActionRow(bothFailed, "t1").retryAction).toBe("pause");
    expect(goalActionRow(bothFailed, "t2").error).toBe("second failed");
    expect(goalActionRow(bothFailed, "t2").retryAction).toBe("clear");
    const retried = beginGoalAction(bothFailed, "t1", "pause");
    expect(goalActionRow(retried.state, "t1").error).toBeNull();
    expect(goalActionRow(retried.state, "t2").error).toBe("second failed");
  });

  it("ignores replies for a thread that has no request in flight", () => {
    const done = goalActionDone(INITIAL_GOAL_ACTION, "t1", 1);
    expect(done).toBe(INITIAL_GOAL_ACTION);
    const failed = goalActionFailed(
      INITIAL_GOAL_ACTION,
      "t1",
      1,
      "pause",
      null,
      "late failure",
    );
    expect(failed).toBe(INITIAL_GOAL_ACTION);
    expect(isGoalActionCurrent(INITIAL_GOAL_ACTION, "t1", 1)).toBe(false);
  });
});
