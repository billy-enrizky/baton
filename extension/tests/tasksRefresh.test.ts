import { describe, expect, it } from "bun:test";
import {
  INITIAL_TASKS_REFRESH,
  beginTasksRefresh,
  isTasksRefreshCurrent,
  tasksRefreshDone,
  tasksRefreshFailed,
  tasksRefreshView,
  type TasksRefreshState,
} from "../src/workspace/tasksRefresh";
import type { TaskReport } from "../src/workspace/tasks";

const CWD_A = "/repo-a";
const CWD_B = "/repo-b";

function report(cwd: string, repo = "owner/repo"): TaskReport {
  return {
    cwd,
    repo,
    issues: [],
    gitlab: [],
    pull_requests: [],
    linear: [],
    github_error: null,
    gitlab_error: null,
    linear_error: null,
  };
}

describe("tasks refresh model", () => {
  it("starts empty and asks the page to load the active cwd immediately", () => {
    expect(tasksRefreshView(INITIAL_TASKS_REFRESH, CWD_A)).toEqual({
      busy: false,
      ready: false,
      report: null,
      error: null,
      loading: true,
      needsLoad: true,
    });
  });

  it("ignores an empty cwd", () => {
    const start = beginTasksRefresh(INITIAL_TASKS_REFRESH, "   ");
    expect(start.started).toBe(false);
    expect(start.requestId).toBeNull();
    expect(start.state).toBe(INITIAL_TASKS_REFRESH);
    expect(tasksRefreshView(INITIAL_TASKS_REFRESH, "")).toEqual({
      busy: false,
      ready: false,
      report: null,
      error: null,
      loading: false,
      needsLoad: false,
    });
  });

  it("marks only the requested cwd busy and keeps its spinner state", () => {
    const start = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    expect(start.started).toBe(true);
    expect(start.requestId).toBe(1);
    expect(tasksRefreshView(start.state, CWD_A)).toEqual({
      busy: true,
      ready: false,
      report: null,
      error: null,
      loading: true,
      needsLoad: false,
    });
    expect(tasksRefreshView(start.state, CWD_B)).toEqual({
      busy: false,
      ready: false,
      report: null,
      error: null,
      loading: true,
      needsLoad: true,
    });
  });

  it("drops a repeat Refresh for the cwd that is already loading", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const again = beginTasksRefresh(first.state, CWD_A);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isTasksRefreshCurrent(again.state, CWD_A, first.requestId!)).toBe(true);
  });

  it("lets another cwd start while the first cwd is still loading", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const second = beginTasksRefresh(first.state, CWD_B);
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(tasksRefreshView(second.state, CWD_A).busy).toBe(true);
    expect(tasksRefreshView(second.state, CWD_B).busy).toBe(true);
    expect(isTasksRefreshCurrent(second.state, CWD_A, first.requestId!)).toBe(true);
    expect(isTasksRefreshCurrent(second.state, CWD_B, second.requestId!)).toBe(true);
  });

  it("settles one cwd without clearing the other cwd's spinner", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const second = beginTasksRefresh(first.state, CWD_B);
    const done = tasksRefreshDone(
      second.state,
      CWD_A,
      first.requestId!,
      report(CWD_A),
    );
    expect(tasksRefreshView(done, CWD_A)).toMatchObject({
      busy: false,
      ready: true,
      report: report(CWD_A),
      error: null,
      loading: false,
      needsLoad: false,
    });
    expect(tasksRefreshView(done, CWD_B).busy).toBe(true);
    expect(tasksRefreshView(done, CWD_B).loading).toBe(true);
  });

  it("hides another cwd's report until that cwd has loaded", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const done = tasksRefreshDone(
      first.state,
      CWD_A,
      first.requestId!,
      report(CWD_A),
    );
    expect(tasksRefreshView(done, CWD_A).report).toEqual(report(CWD_A));
    expect(tasksRefreshView(done, CWD_B)).toEqual({
      busy: false,
      ready: false,
      report: null,
      error: null,
      loading: true,
      needsLoad: true,
    });
  });

  it("drops a stale success after a newer request for the same cwd would exist", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const failed = tasksRefreshFailed(first.state, CWD_A, first.requestId!, "timeout");
    const retry = beginTasksRefresh(failed, CWD_A);
    expect(isTasksRefreshCurrent(retry.state, CWD_A, first.requestId!)).toBe(false);
    const stale = tasksRefreshDone(
      retry.state,
      CWD_A,
      first.requestId!,
      report(CWD_A),
    );
    expect(stale).toBe(retry.state);
    expect(tasksRefreshView(stale, CWD_A).busy).toBe(true);
    expect(tasksRefreshView(stale, CWD_A).report).toBeNull();
  });

  it("drops a stale failure without clearing the newer spinner or setting an error", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const failed = tasksRefreshFailed(first.state, CWD_A, first.requestId!, "timeout");
    const retry = beginTasksRefresh(failed, CWD_A);
    const stale = tasksRefreshFailed(
      retry.state,
      CWD_A,
      first.requestId!,
      "stale failure",
    );
    expect(stale).toBe(retry.state);
    expect(tasksRefreshView(stale, CWD_A).error).toBeNull();
    expect(tasksRefreshView(stale, CWD_A).busy).toBe(true);
  });

  it("keeps the loaded report when a refresh fails and shows the plain error", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const loaded = tasksRefreshDone(
      first.state,
      CWD_A,
      first.requestId!,
      report(CWD_A),
    );
    const refresh = beginTasksRefresh(loaded, CWD_A);
    expect(tasksRefreshView(refresh.state, CWD_A)).toMatchObject({
      busy: true,
      ready: true,
      report: report(CWD_A),
      error: null,
      loading: false,
      needsLoad: false,
    });
    const failed = tasksRefreshFailed(
      refresh.state,
      CWD_A,
      refresh.requestId!,
      "Error: native host timed out (tasks-list)",
    );
    expect(tasksRefreshView(failed, CWD_A)).toEqual({
      busy: false,
      ready: true,
      report: report(CWD_A),
      error: "Error: native host timed out (tasks-list)",
      loading: false,
      needsLoad: false,
    });
  });

  it("shows a failed first load inline and waits for a manual retry", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const failed = tasksRefreshFailed(
      first.state,
      CWD_A,
      first.requestId!,
      "gh is not logged in",
    );
    expect(tasksRefreshView(failed, CWD_A)).toEqual({
      busy: false,
      ready: false,
      report: null,
      error: "gh is not logged in",
      loading: false,
      needsLoad: false,
    });
    expect(tasksRefreshView(failed, CWD_B).needsLoad).toBe(true);
  });

  it("keeps a failure scoped to its own cwd", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const failed = tasksRefreshFailed(first.state, CWD_A, first.requestId!, "timeout");
    expect(tasksRefreshView(failed, CWD_A).error).toBe("timeout");
    expect(tasksRefreshView(failed, CWD_B).error).toBeNull();
  });

  it("clears a failure only when that cwd retries and never touches another cwd's failure", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const failedA = tasksRefreshFailed(first.state, CWD_A, first.requestId!, "timeout a");
    const second = beginTasksRefresh(failedA, CWD_B);
    const failedB = tasksRefreshFailed(second.state, CWD_B, second.requestId!, "timeout b");
    const retryA = beginTasksRefresh(failedB, CWD_A);
    expect(tasksRefreshView(retryA.state, CWD_A)).toMatchObject({
      busy: true,
      error: null,
      loading: true,
      needsLoad: false,
    });
    expect(tasksRefreshView(retryA.state, CWD_B).error).toBe("timeout b");
  });

  it("keeps a refreshed report and clears the error on success", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const loaded = tasksRefreshDone(
      first.state,
      CWD_A,
      first.requestId!,
      report(CWD_A, "old/repo"),
    );
    const refresh = beginTasksRefresh(loaded, CWD_A);
    const failed = tasksRefreshFailed(refresh.state, CWD_A, refresh.requestId!, "timeout");
    const retry = beginTasksRefresh(failed, CWD_A);
    const done = tasksRefreshDone(
      retry.state,
      CWD_A,
      retry.requestId!,
      report(CWD_A, "new/repo"),
    );
    expect(tasksRefreshView(done, CWD_A)).toEqual({
      busy: false,
      ready: true,
      report: report(CWD_A, "new/repo"),
      error: null,
      loading: false,
      needsLoad: false,
    });
  });

  it("ignores duplicate settlement replies", () => {
    const first = beginTasksRefresh(INITIAL_TASKS_REFRESH, CWD_A);
    const done = tasksRefreshDone(
      first.state,
      CWD_A,
      first.requestId!,
      report(CWD_A),
    );
    expect(tasksRefreshDone(done, CWD_A, first.requestId!, report(CWD_B))).toBe(done);
    expect(tasksRefreshFailed(done, CWD_A, first.requestId!, "late")).toBe(done);
  });

  it("ignores a reply for a cwd that never started a request", () => {
    expect(
      tasksRefreshDone(INITIAL_TASKS_REFRESH, CWD_A, 1, report(CWD_A)),
    ).toBe(INITIAL_TASKS_REFRESH);
    expect(tasksRefreshFailed(INITIAL_TASKS_REFRESH, CWD_A, 1, "late")).toBe(
      INITIAL_TASKS_REFRESH,
    );
  });

  it("holds the model invariants across concurrent cwds, failures, and retries", () => {
    let state: TasksRefreshState = INITIAL_TASKS_REFRESH;
    const assertView = (key: string) => {
      const view = tasksRefreshView(state, key);
      if (view.busy) expect(state.pending[key]).toBeDefined();
      if (view.error !== null) expect(state.failures[key]?.message).toBe(view.error);
      if (view.report !== null) expect(state.reports[key]).toEqual(view.report);
      expect(view.loading && view.ready).toBe(false);
    };

    const a1 = beginTasksRefresh(state, CWD_A);
    state = a1.state;
    assertView(CWD_A);
    const b1 = beginTasksRefresh(state, CWD_B);
    state = b1.state;
    assertView(CWD_A);
    assertView(CWD_B);
    state = tasksRefreshDone(state, CWD_A, a1.requestId!, report(CWD_A, "a/repo"));
    assertView(CWD_A);
    expect(tasksRefreshView(state, CWD_B).busy).toBe(true);
    state = tasksRefreshFailed(state, CWD_B, b1.requestId!, "timeout b");
    assertView(CWD_B);
    const b2 = beginTasksRefresh(state, CWD_B);
    state = b2.state;
    assertView(CWD_B);
    state = tasksRefreshDone(state, CWD_B, b2.requestId!, report(CWD_B, "b/repo"));
    assertView(CWD_A);
    assertView(CWD_B);
  });
});
