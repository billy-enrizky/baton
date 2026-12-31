import type { LocalImportReport } from "./catalog";

/// One explicit lifecycle for the local import scan (`local-import`). The
/// Skills and MCP page owns one scan at a time: a repeat scan while one is in
/// flight is dropped, only the newest request id settles it, a failed scan
/// ends its spinner and keeps the cwd Try again replays, starting a scan
/// clears the previous failure, and changing the active cwd clears a failure
/// for the old cwd without touching a scan in flight.

export type LocalImportScanTarget = {
  requestId: number;
  cwd: string;
};

export type LocalImportScanFailure = {
  message: string;
  cwd: string;
};

export type LocalImportScanState = {
  /// Monotonic id for the newest scan; kept across clears.
  seq: number;
  /// In-flight scan, or null when idle.
  pending: LocalImportScanTarget | null;
  /// Newest failure, with the cwd Try again replays.
  failure: LocalImportScanFailure | null;
};

export const INITIAL_LOCAL_IMPORT_SCAN: LocalImportScanState = {
  seq: 0,
  pending: null,
  failure: null,
};

export type LocalImportScanBegin = {
  started: boolean;
  requestId: number | null;
  state: LocalImportScanState;
};

/// Starts one scan for `cwd`. A scan while another is in flight is dropped; a
/// fresh scan clears the previous failure.
export function beginLocalImportScan(
  state: LocalImportScanState,
  cwd: string,
): LocalImportScanBegin {
  if (state.pending) return { started: false, requestId: null, state };
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: { requestId, cwd: cwd.trim() },
      failure: null,
    },
  };
}

export type LocalImportScanDecision =
  | { kind: "start"; requestId: number; state: LocalImportScanState }
  | { kind: "wait" }
  | { kind: "drop" };

/// Decides what a scan caller does now: start a scan, drop a plain repeat
/// while one is in flight, or wait for the in-flight scan to settle first
/// (only when `afterPending` is set, for a rescan triggered by a host change).
export function requestLocalImportScan(
  state: LocalImportScanState,
  cwd: string,
  afterPending: boolean,
): LocalImportScanDecision {
  const begun = beginLocalImportScan(state, cwd);
  if (begun.started && begun.requestId !== null) {
    return { kind: "start", requestId: begun.requestId, state: begun.state };
  }
  return afterPending ? { kind: "wait" } : { kind: "drop" };
}

/// True only while `requestId` is still the newest scan.
export function isLocalImportScanCurrent(
  state: LocalImportScanState,
  requestId: number,
): boolean {
  return state.pending?.requestId === requestId;
}

/// The newest scan landed, so its spinner clears and no failure shows.
export function localImportScanDone(
  state: LocalImportScanState,
  requestId: number,
): LocalImportScanState {
  if (!isLocalImportScanCurrent(state, requestId)) return state;
  return { seq: state.seq, pending: null, failure: null };
}

/// The newest scan failed, so its spinner clears and the plain error shows in
/// Skills and MCP with Try again replaying the exact cwd.
export function localImportScanFailed(
  state: LocalImportScanState,
  requestId: number,
  message: string,
): LocalImportScanState {
  const pending = state.pending;
  if (pending === null || pending.requestId !== requestId) return state;
  return {
    seq: state.seq,
    pending: null,
    failure: { message, cwd: pending.cwd },
  };
}

/// Changing the active cwd clears a failure for the old cwd only; a scan in
/// flight and the request id counter are untouched.
export function clearLocalImportScanFailure(
  state: LocalImportScanState,
): LocalImportScanState {
  if (state.failure === null) return state;
  return { ...state, failure: null };
}

export type LocalImportScanView = {
  /// A scan is in flight, so Rescan spins and is disabled.
  busy: boolean;
  /// Plain failure for the scan, else null.
  error: string | null;
  /// The cwd Try again replays, else null.
  retryCwd: string | null;
};

export function localImportScanView(
  state: LocalImportScanState,
): LocalImportScanView {
  return {
    busy: state.pending !== null,
    error: state.failure?.message ?? null,
    retryCwd: state.failure?.cwd ?? null,
  };
}

/// Folds a scan reply into the accumulated report: session counts add up
/// because each scan only imports new sessions, threads dedupe by id, and the
/// newest scan's inventory (skills, MCP servers, settings, diagnostics)
/// replaces the previous one.
export function mergeLocalImportReport(
  current: LocalImportReport | null,
  report: LocalImportReport,
): LocalImportReport {
  if (!current) return report;
  const threads = new Map(current.threads.map((entry) => [entry.id, entry]));
  for (const entry of report.threads) threads.set(entry.id, entry);
  return {
    ...report,
    sessions_found: current.sessions_found + report.sessions_found,
    sessions_imported: current.sessions_imported + report.sessions_imported,
    sessions_failed: [...current.sessions_failed, ...report.sessions_failed],
    threads: Array.from(threads.values()).slice(0, 200),
  };
}
