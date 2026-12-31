import type { TaskReport } from "./tasks";

/// One explicit keyed lifecycle for the Tasks page listing (`tasks-list`).
/// Every cwd owns at most one in-flight refresh, one loaded report, and one
/// failure with Try again. A repeat Refresh for the same cwd is dropped,
/// another cwd can load at the same time without blocking or clearing the
/// first, and only the newest request id for a cwd can settle it. A failed
/// refresh keeps the report already loaded for that cwd and surfaces the plain
/// error inline instead of the workspace banner.

export type TasksRefreshRequest = {
  requestId: number;
  key: string;
};

export type TasksRefreshFailure = {
  key: string;
  message: string;
};

export type TasksRefreshState = {
  /// Monotonic id for the newest request across every cwd.
  seq: number;
  /// In-flight refresh per cwd key.
  pending: Record<string, TasksRefreshRequest>;
  /// Newest successful report per cwd key.
  reports: Record<string, TaskReport>;
  /// Newest failure per cwd key.
  failures: Record<string, TasksRefreshFailure>;
};

export const INITIAL_TASKS_REFRESH: TasksRefreshState = {
  seq: 0,
  pending: {},
  reports: {},
  failures: {},
};

export type TasksRefreshBegin = {
  started: boolean;
  requestId: number | null;
  state: TasksRefreshState;
};

/// Starts one refresh for `key`. A repeat Refresh while the same cwd is in
/// flight is dropped; another cwd starts its own request independently and
/// keeps any existing report and failure for the others.
export function beginTasksRefresh(
  state: TasksRefreshState,
  key: string,
): TasksRefreshBegin {
  const clean = key.trim();
  if (!clean) return { started: false, requestId: null, state };
  if (state.pending[clean]) return { started: false, requestId: null, state };
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[clean];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [clean]: { requestId, key: clean },
      },
      reports: state.reports,
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its cwd.
export function isTasksRefreshCurrent(
  state: TasksRefreshState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest refresh for this cwd landed, so its spinner clears, its plain
/// error clears, and its report is cached for the next visit.
export function tasksRefreshDone(
  state: TasksRefreshState,
  key: string,
  requestId: number,
  report: TaskReport,
): TasksRefreshState {
  if (!isTasksRefreshCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return {
    ...state,
    pending,
    reports: { ...state.reports, [key]: report },
    failures,
  };
}

/// The newest refresh for this cwd failed, so its spinner clears and its plain
/// error shows on the Tasks page. Any report already loaded for this cwd stays
/// on screen so a failed refresh never erases the listing.
export function tasksRefreshFailed(
  state: TasksRefreshState,
  key: string,
  requestId: number,
  message: string,
): TasksRefreshState {
  if (!isTasksRefreshCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    ...state,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, message },
    },
  };
}

export type TasksRefreshView = {
  /// This cwd has a refresh request in flight.
  busy: boolean;
  /// A report for this cwd is loaded and may be rendered.
  ready: boolean;
  /// Report for this cwd only, else null.
  report: TaskReport | null;
  /// Plain failure for this cwd only, else null.
  error: string | null;
  /// No report or error yet and a load is in flight or needs to start, so the
  /// page should show its loading line with a spinner.
  loading: boolean;
  /// No request is in flight, no failure is recorded, and no report is loaded
  /// for this cwd, so the page effect should start one.
  needsLoad: boolean;
};

export function tasksRefreshView(
  state: TasksRefreshState,
  key: string,
): TasksRefreshView {
  const clean = key.trim();
  if (!clean) {
    return {
      busy: false,
      ready: false,
      report: null,
      error: null,
      loading: false,
      needsLoad: false,
    };
  }
  const pending = state.pending[clean];
  const report = state.reports[clean] ?? null;
  const failure = state.failures[clean] ?? null;
  const ready = report !== null;
  const busy = pending !== undefined;
  const error = failure?.message ?? null;
  const needsLoad = !busy && failure === null && !ready;
  const loading = !ready && error === null && (busy || needsLoad);
  return { busy, ready, report, error, loading, needsLoad };
}
