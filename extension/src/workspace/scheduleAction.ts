/// One explicit lifecycle for the Automations schedule actions
/// (`schedule-list`, `schedule-add`, `schedule-runs`, `schedule-pause`,
/// `schedule-resume`, `schedule-remove`, `schedule-trigger`). Each schedule
/// row owns at most one in-flight action: a repeat click on a row that is
/// still working is dropped, another row can act while the first is still
/// working, only the newest request for a row clears its spinner or shows its
/// error, and a failure stays on its own row with Try again until that row
/// acts again. The page actions (refresh and create) share one page key the
/// same way.

export type ScheduleAction =
  | "refresh"
  | "create"
  | "runs"
  | "pause"
  | "resume"
  | "remove"
  | "trigger";

/// Schedule ids are UUIDs, so the page key cannot collide with a row.
export const SCHEDULE_PAGE_KEY = "page";

export type ScheduleActionRequest = {
  requestId: number;
  key: string;
  action: ScheduleAction;
};

export type ScheduleActionFailure = {
  key: string;
  action: ScheduleAction;
  message: string;
};

export type ScheduleActionState = {
  /// Monotonic id for the newest request across every key.
  seq: number;
  /// In-flight request per schedule id or `SCHEDULE_PAGE_KEY`.
  pending: Record<string, ScheduleActionRequest>;
  /// Failure per schedule id or `SCHEDULE_PAGE_KEY`.
  failures: Record<string, ScheduleActionFailure>;
};

export const INITIAL_SCHEDULE_ACTION: ScheduleActionState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type ScheduleActionBegin = {
  started: boolean;
  requestId: number | null;
  state: ScheduleActionState;
};

/// Starts one row or page action. A repeat click on the key that is already
/// working is dropped; another key starts its own request without clearing the
/// first key's spinner or failure.
export function beginScheduleAction(
  state: ScheduleActionState,
  key: string,
  action: ScheduleAction,
): ScheduleActionBegin {
  if (state.pending[key]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [key]: { requestId, key, action },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its key.
export function isScheduleActionCurrent(
  state: ScheduleActionState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest reply for this key landed, so its spinner clears.
export function scheduleActionDone(
  state: ScheduleActionState,
  key: string,
  requestId: number,
): ScheduleActionState {
  if (!isScheduleActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this key landed, so its spinner clears and the plain
/// error shows on that row only.
export function scheduleActionFailed(
  state: ScheduleActionState,
  key: string,
  requestId: number,
  action: ScheduleAction,
  message: string,
): ScheduleActionState {
  if (!isScheduleActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, action, message },
    },
  };
}

export type ScheduleActionRowView = {
  /// This row (or the page) has an action in flight.
  busy: boolean;
  /// The action in flight for this row or the page.
  action: ScheduleAction | null;
  /// Plain failure for this row only, else null.
  error: string | null;
  /// The action Try again replays for this row: a failed pause stays a pause
  /// and a failed resume stays a resume, whatever the row shows now.
  retryAction: ScheduleAction | null;
};

export function scheduleActionRow(
  state: ScheduleActionState,
  key: string,
): ScheduleActionRowView {
  const pending = state.pending[key];
  const failure = state.failures[key] ?? null;
  return {
    busy: pending !== undefined,
    action: pending?.action ?? null,
    error: failure?.message ?? null,
    retryAction: failure?.action ?? null,
  };
}
