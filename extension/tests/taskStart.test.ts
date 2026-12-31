import { describe, expect, it } from "bun:test";
import {
  INITIAL_TASK_START,
  beginTaskStart,
  isTaskStartCurrent,
  taskStartDone,
  taskStartFailed,
  taskStartRow,
} from "../src/workspace/taskStart";
import { taskKey, type TaskStart } from "../src/workspace/tasks";

const IDLE_ROW = {
  busy: false,
  error: null,
  retryTarget: null,
};

const ISSUE_12: TaskStart = { number: 12 };
const ISSUE_7: TaskStart = { number: 7 };
const KEY_12 = taskKey(ISSUE_12);
const KEY_7 = taskKey(ISSUE_7);

describe("task start model", () => {
  it("starts with every task idle and no error", () => {
    expect(taskStartRow(INITIAL_TASK_START, KEY_12)).toEqual(IDLE_ROW);
  });

  it("marks only the clicked task busy", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(taskStartRow(first.state, KEY_12)).toEqual({
      busy: true,
      error: null,
      retryTarget: null,
    });
    expect(taskStartRow(first.state, KEY_7)).toEqual(IDLE_ROW);
  });

  it("drops a repeat click on the task that is still starting", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const again = beginTaskStart(first.state, KEY_12, ISSUE_12);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isTaskStartCurrent(again.state, KEY_12, first.requestId!)).toBe(true);
  });

  it("starts another task while the first task is still starting", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const second = beginTaskStart(first.state, KEY_7, ISSUE_7);
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(taskStartRow(second.state, KEY_12).busy).toBe(true);
    expect(taskStartRow(second.state, KEY_7)).toEqual({
      busy: true,
      error: null,
      retryTarget: null,
    });
  });

  it("clears only the settled task's spinner", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const second = beginTaskStart(first.state, KEY_7, ISSUE_7);
    const settled = taskStartDone(second.state, KEY_12, first.requestId!);
    expect(taskStartRow(settled, KEY_12).busy).toBe(false);
    expect(taskStartRow(settled, KEY_7).busy).toBe(true);
  });

  it("shows a failure on the failed task only and remembers the target", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const second = beginTaskStart(first.state, KEY_7, ISSUE_7);
    const failed = taskStartFailed(
      second.state,
      KEY_12,
      first.requestId!,
      "The host is not reachable.",
    );
    expect(taskStartRow(failed, KEY_12)).toEqual({
      busy: false,
      error: "The host is not reachable.",
      retryTarget: ISSUE_12,
    });
    expect(taskStartRow(failed, KEY_7)).toEqual({
      busy: true,
      error: null,
      retryTarget: null,
    });
  });

  it("keeps a failure across another task's begin and fail", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const failed = taskStartFailed(first.state, KEY_12, first.requestId!, "timed out");
    const second = beginTaskStart(failed, KEY_7, ISSUE_7);
    expect(taskStartRow(second.state, KEY_12)).toEqual({
      busy: false,
      error: "timed out",
      retryTarget: ISSUE_12,
    });
    expect(taskStartRow(second.state, KEY_7).busy).toBe(true);
    const bothFailed = taskStartFailed(
      second.state,
      KEY_7,
      second.requestId!,
      "gh failed",
    );
    expect(taskStartRow(bothFailed, KEY_12).error).toBe("timed out");
    expect(taskStartRow(bothFailed, KEY_7)).toEqual({
      busy: false,
      error: "gh failed",
      retryTarget: ISSUE_7,
    });
  });

  it("drops a stale success reply for a task that settled", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const second = beginTaskStart(first.state, KEY_7, ISSUE_7);
    const stale = taskStartDone(second.state, KEY_7, first.requestId!);
    expect(stale).toBe(second.state);
  });

  it("drops a stale failure reply for another task", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const second = beginTaskStart(first.state, KEY_7, ISSUE_7);
    const stale = taskStartFailed(second.state, KEY_7, first.requestId!, "wrong request");
    expect(stale).toBe(second.state);
  });

  it("clears the task's failure when the user starts it again", () => {
    const first = beginTaskStart(INITIAL_TASK_START, KEY_12, ISSUE_12);
    const failed = taskStartFailed(first.state, KEY_12, first.requestId!, "timed out");
    const retried = beginTaskStart(failed, KEY_12, ISSUE_12);
    expect(retried.started).toBe(true);
    expect(taskStartRow(retried.state, KEY_12)).toEqual({
      busy: true,
      error: null,
      retryTarget: null,
    });
  });

  it("ignores a reply with no pending request", () => {
    expect(taskStartDone(INITIAL_TASK_START, KEY_12, 1)).toBe(INITIAL_TASK_START);
    expect(taskStartFailed(INITIAL_TASK_START, KEY_12, 1, "late")).toBe(
      INITIAL_TASK_START,
    );
    expect(INITIAL_TASK_START.failures[KEY_12]).toBeUndefined();
  });

  it("keeps GitLab and Linear targets for Try again", () => {
    const gitlab: TaskStart = { gitlab: 41 };
    const gitlabKey = taskKey(gitlab);
    const gitlabStart = beginTaskStart(INITIAL_TASK_START, gitlabKey, gitlab);
    expect(gitlabKey).toBe("gitlab:41");
    const gitlabFail = taskStartFailed(
      gitlabStart.state,
      gitlabKey,
      gitlabStart.requestId!,
      "glab failed",
    );
    expect(taskStartRow(gitlabFail, gitlabKey).retryTarget).toEqual({ gitlab: 41 });

    const linear: TaskStart = { linear: "ENG-7" };
    const linearKey = taskKey(linear);
    const linearStart = beginTaskStart(INITIAL_TASK_START, linearKey, linear);
    expect(linearKey).toBe("linear:ENG-7");
    const linearFail = taskStartFailed(
      linearStart.state,
      linearKey,
      linearStart.requestId!,
      "linear failed",
    );
    expect(taskStartRow(linearFail, linearKey).retryTarget).toEqual({ linear: "ENG-7" });
  });
});
