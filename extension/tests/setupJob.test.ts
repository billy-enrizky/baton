import { describe, expect, test } from "bun:test";
import {
  INITIAL_SETUP_JOB,
  attachSetupJob,
  beginSetupJob,
  cancelSetupJob,
  continueSetupJob,
  isSetupJobCurrent,
  resetSetupJob,
  settleSetupJob,
  setupJobContinuesWithSignIn,
  updateSetupJob,
} from "../src/workspace/setupJob";
import type { OnboardingJob } from "../src/workspace/providerSetupModel";

function snapshot(overrides: Partial<OnboardingJob> = {}): OnboardingJob {
  return {
    job_id: "job-1",
    kind: "install",
    provider: "claude",
    profile: null,
    state: "running",
    oauth_url: null,
    device_code: null,
    message: null,
    hint: null,
    exit_code: null,
    lines: [],
    steps: [],
    step_index: 0,
    installed: null,
    path: null,
    version: null,
    started_at: 0,
    finished_at: null,
    ...overrides,
  };
}

describe("provider setup job state machine", () => {
  test("starts idle with no job, snapshot, or current request", () => {
    expect(INITIAL_SETUP_JOB).toEqual({
      phase: "idle",
      kind: null,
      jobId: null,
      snapshot: null,
      continueWithSignIn: false,
      requestId: 0,
    });
    expect(isSetupJobCurrent(INITIAL_SETUP_JOB, 0)).toBe(false);
    expect(isSetupJobCurrent(INITIAL_SETUP_JOB, 1)).toBe(false);
    expect(setupJobContinuesWithSignIn(INITIAL_SETUP_JOB, 1)).toBe(false);
  });

  test("starts one job with a monotonic id and drops a second while it runs", () => {
    const install = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    expect(install.started).toBe(true);
    expect(install.requestId).toBe(1);
    expect(install.state).toEqual({
      phase: "running",
      kind: "install",
      jobId: null,
      snapshot: null,
      continueWithSignIn: true,
      requestId: 1,
    });
    expect(isSetupJobCurrent(install.state, 1)).toBe(true);
    for (const kind of ["install", "login"] as const) {
      const dropped = beginSetupJob(install.state, kind);
      expect(dropped.started).toBe(false);
      expect(dropped.requestId).toBeNull();
      expect(dropped.state).toBe(install.state);
    }
  });

  test("only an install carries the sign-in continuation", () => {
    const signIn = beginSetupJob(INITIAL_SETUP_JOB, "login", true);
    expect(signIn.state.continueWithSignIn).toBe(false);
    expect(setupJobContinuesWithSignIn(signIn.state, 1)).toBe(false);
    const plain = beginSetupJob(INITIAL_SETUP_JOB, "install");
    expect(plain.state.continueWithSignIn).toBe(false);
    expect(setupJobContinuesWithSignIn(plain.state, 1)).toBe(false);
  });

  test("attaches the start reply to the newest job and drops an older reply", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    const attached = attachSetupJob(run.state, 1, snapshot({ job_id: "install-1" }));
    expect(attached.jobId).toBe("install-1");
    expect(attached.snapshot?.job_id).toBe("install-1");
    expect(attachSetupJob(attached, 0, snapshot({ job_id: "old" }))).toBe(attached);
    expect(attachSetupJob(INITIAL_SETUP_JOB, 1, snapshot())).toBe(INITIAL_SETUP_JOB);
  });

  test("updates the panel snapshot for the newest job and drops a stale snapshot", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "login");
    const attached = attachSetupJob(run.state, 1, snapshot({ kind: "login" }));
    const next = updateSetupJob(
      attached,
      1,
      snapshot({ kind: "login", device_code: "ABCD-1234" }),
    );
    expect(next.snapshot?.device_code).toBe("ABCD-1234");
    expect(next.jobId).toBe("job-1");
    expect(updateSetupJob(next, 2, snapshot({ device_code: "stale" }))).toBe(next);
  });

  test("continues a successful subscription install into sign-in under a new id", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    const attached = attachSetupJob(run.state, 1, snapshot({ job_id: "install-1" }));
    expect(setupJobContinuesWithSignIn(attached, 1)).toBe(true);
    expect(setupJobContinuesWithSignIn(attached, 2)).toBe(false);
    const login = continueSetupJob(attached, 1, "login");
    expect(login).toEqual({
      phase: "running",
      kind: "login",
      jobId: null,
      snapshot: null,
      continueWithSignIn: false,
      requestId: 2,
    });
    expect(isSetupJobCurrent(login, 1)).toBe(false);
    expect(isSetupJobCurrent(login, 2)).toBe(true);
    expect(setupJobContinuesWithSignIn(login, 2)).toBe(false);
    expect(continueSetupJob(attached, 2, "login")).toBe(attached);
  });

  test("a late install poll cannot paint over the sign-in leg", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    const login = continueSetupJob(run.state, 1, "login");
    expect(updateSetupJob(login, 1, snapshot({ job_id: "install-1" }))).toBe(login);
    expect(attachSetupJob(login, 1, snapshot({ job_id: "install-1" }))).toBe(login);
    expect(settleSetupJob(login, 1)).toBe(login);
  });

  test("settling returns to idle, drops late replies, and never reuses the id", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "login");
    const attached = attachSetupJob(run.state, 1, snapshot({ kind: "login" }));
    const settled = settleSetupJob(attached, 1);
    expect(settled).toEqual({
      phase: "idle",
      kind: null,
      jobId: null,
      snapshot: null,
      continueWithSignIn: false,
      requestId: 1,
    });
    expect(isSetupJobCurrent(settled, 1)).toBe(false);
    expect(attachSetupJob(settled, 1, snapshot())).toBe(settled);
    expect(updateSetupJob(settled, 1, snapshot())).toBe(settled);
    expect(settleSetupJob(settled, 1)).toBe(settled);
    expect(settleSetupJob(attached, 2)).toBe(attached);
    const retry = beginSetupJob(settled, "login");
    expect(retry.requestId).toBe(2);
    expect(isSetupJobCurrent(retry.state, 1)).toBe(false);
  });

  test("cancelling advances the id at once and drops every reply of the cancelled leg", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "login");
    const attached = attachSetupJob(
      run.state,
      1,
      snapshot({ kind: "login", job_id: "login-1", device_code: "ABCD-1234" }),
    );
    const cancelled = cancelSetupJob(attached, 1);
    expect(cancelled.phase).toBe("cancelling");
    expect(cancelled.kind).toBe("login");
    expect(cancelled.jobId).toBe("login-1");
    expect(cancelled.snapshot?.device_code).toBe("ABCD-1234");
    expect(cancelled.continueWithSignIn).toBe(false);
    expect(cancelled.requestId).toBe(2);
    expect(isSetupJobCurrent(cancelled, 1)).toBe(false);
    expect(isSetupJobCurrent(cancelled, 2)).toBe(false);
    expect(attachSetupJob(cancelled, 1, snapshot())).toBe(cancelled);
    expect(updateSetupJob(cancelled, 1, snapshot({ state: "succeeded" }))).toBe(cancelled);
    expect(settleSetupJob(cancelled, 1)).toBe(cancelled);
    expect(continueSetupJob(cancelled, 1, "login")).toBe(cancelled);
    expect(setupJobContinuesWithSignIn(cancelled, 1)).toBe(false);
    const dropped = beginSetupJob(cancelled, "login");
    expect(dropped.started).toBe(false);
    expect(dropped.state).toBe(cancelled);
    expect(cancelSetupJob(cancelled, 2)).toBe(cancelled);
    expect(cancelSetupJob(attached, 2)).toBe(attached);
    const settled = resetSetupJob(cancelled);
    expect(settled.phase).toBe("idle");
    expect(settled.requestId).toBe(3);
  });

  test("cancel only applies to a running sign-in", () => {
    const install = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    expect(cancelSetupJob(install.state, 1)).toBe(install.state);
    expect(cancelSetupJob(INITIAL_SETUP_JOB, 0)).toBe(INITIAL_SETUP_JOB);
  });

  test("resetting invalidates a running job and leaves an idle one alone", () => {
    const run = beginSetupJob(INITIAL_SETUP_JOB, "install", true);
    const reset = resetSetupJob(run.state);
    expect(reset.phase).toBe("idle");
    expect(reset.kind).toBeNull();
    expect(reset.jobId).toBeNull();
    expect(reset.snapshot).toBeNull();
    expect(reset.continueWithSignIn).toBe(false);
    expect(reset.requestId).toBe(2);
    expect(isSetupJobCurrent(reset, 1)).toBe(false);
    expect(updateSetupJob(reset, 1, snapshot())).toBe(reset);
    expect(resetSetupJob(reset)).toBe(reset);
    expect(resetSetupJob(INITIAL_SETUP_JOB)).toBe(INITIAL_SETUP_JOB);
  });
});
