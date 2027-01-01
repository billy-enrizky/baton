/// One explicit lifecycle for the Connect AI sheet's host jobs: a harness
/// install and a subscription sign-in. Only one job runs at a time; a cancel,
/// a new sheet, or leaving the sheet advances the id so a late start reply or
/// poll snapshot never paints. A successful install on a subscription sheet
/// continues straight into sign-in, so the user does not press a second
/// button, and a poll error or timeout settles the job so the job panel never
/// keeps spinning with idle controls.

import type { OnboardingJob } from "./providerSetupModel";

export type SetupJobKind = "install" | "login";

export type SetupJobPhase = "idle" | "running";

export type SetupJobState = {
  phase: SetupJobPhase;
  /// The job kind in flight, null while idle.
  kind: SetupJobKind | null;
  /// Host job id once the start reply names it, null before and while idle.
  jobId: string | null;
  /// Newest host snapshot for the job panel while running, else null.
  snapshot: OnboardingJob | null;
  /// True while a running install on a subscription sheet continues into sign-in.
  continueWithSignIn: boolean;
  /// Monotonic id for the newest run; every await and poll tick checks it.
  requestId: number;
};

export const INITIAL_SETUP_JOB: SetupJobState = {
  phase: "idle",
  kind: null,
  jobId: null,
  snapshot: null,
  continueWithSignIn: false,
  requestId: 0,
};

export type SetupJobBegin = {
  started: boolean;
  requestId: number | null;
  state: SetupJobState;
};

/// Starts one job from idle. A click while a job is in flight is dropped.
export function beginSetupJob(
  state: SetupJobState,
  kind: SetupJobKind,
  continueWithSignIn = false,
): SetupJobBegin {
  if (state.phase === "running") {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: "running",
      kind,
      jobId: null,
      snapshot: null,
      continueWithSignIn: kind === "install" && continueWithSignIn,
      requestId,
    },
  };
}

/// True while `requestId` is the job on screen. A reply or poll for an
/// earlier job is dropped.
export function isSetupJobCurrent(
  state: SetupJobState,
  requestId: number,
): boolean {
  return state.phase === "running" && state.requestId === requestId;
}

/// The start reply names the host job and paints its first snapshot.
export function attachSetupJob(
  state: SetupJobState,
  requestId: number,
  snapshot: OnboardingJob,
): SetupJobState {
  if (!isSetupJobCurrent(state, requestId)) return state;
  return { ...state, jobId: snapshot.job_id, snapshot };
}

/// A poll snapshot for the newest job. A snapshot for an older job is dropped.
export function updateSetupJob(
  state: SetupJobState,
  requestId: number,
  snapshot: OnboardingJob,
): SetupJobState {
  if (!isSetupJobCurrent(state, requestId)) return state;
  return { ...state, snapshot };
}

/// A successful install on a subscription sheet continues into sign-in; every
/// other job settles where it is.
export function setupJobContinuesWithSignIn(
  state: SetupJobState,
  requestId: number,
): boolean {
  return (
    isSetupJobCurrent(state, requestId) &&
    state.kind === "install" &&
    state.continueWithSignIn
  );
}

/// Starts the sign-in leg of the same chain. The install's request id is
/// replaced, so a late install poll paints nothing.
export function continueSetupJob(
  state: SetupJobState,
  requestId: number,
  kind: SetupJobKind,
): SetupJobState {
  if (!isSetupJobCurrent(state, requestId)) return state;
  return {
    phase: "running",
    kind,
    jobId: null,
    snapshot: null,
    continueWithSignIn: false,
    requestId: state.requestId + 1,
  };
}

/// The newest job reached a terminal state and the sheet shows its notice;
/// controls are idle again. The id is kept so a late reply for the settled
/// job never matches the next run.
export function settleSetupJob(
  state: SetupJobState,
  requestId: number,
): SetupJobState {
  if (!isSetupJobCurrent(state, requestId)) return state;
  return {
    phase: "idle",
    kind: null,
    jobId: null,
    snapshot: null,
    continueWithSignIn: false,
    requestId: state.requestId,
  };
}

/// Cancel, Back, or switching the sheet invalidates the running job so its
/// late start reply or poll snapshot paints nothing.
export function resetSetupJob(state: SetupJobState): SetupJobState {
  if (state.phase === "idle") return state;
  return {
    phase: "idle",
    kind: null,
    jobId: null,
    snapshot: null,
    continueWithSignIn: false,
    requestId: state.requestId + 1,
  };
}
