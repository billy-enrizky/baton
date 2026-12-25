import type { GitCheckRow } from "./catalog";

export type CheckStatusTone = "pass" | "fail" | "pending" | "neutral";

export function checkStatusTone(check: Pick<GitCheckRow, "bucket" | "state">): CheckStatusTone {
  const bucket = check.bucket.trim().toLowerCase();
  const state = check.state.trim().toLowerCase();
  if (bucket === "pass" || state === "success" || state === "passed") {
    return "pass";
  }
  if (
    bucket === "fail" ||
    bucket === "cancel" ||
    state === "failure" ||
    state === "failed" ||
    state === "error" ||
    state === "cancelled" ||
    state === "canceled" ||
    state === "timed_out"
  ) {
    return "fail";
  }
  if (
    bucket === "pending" ||
    state === "pending" ||
    state === "queued" ||
    state === "in_progress" ||
    state === "running"
  ) {
    return "pending";
  }
  return "neutral";
}

export function checkStatusLabel(check: Pick<GitCheckRow, "bucket" | "state">): string {
  const tone = checkStatusTone(check);
  if (tone === "pass") return "Passed";
  if (tone === "fail") return "Failed";
  if (tone === "pending") return "Pending";
  const cleaned = check.state.trim();
  return cleaned || "Skipped";
}

export function summarizeChecks(checks: GitCheckRow[]) {
  let passed = 0;
  let failed = 0;
  let pending = 0;
  for (const check of checks) {
    const tone = checkStatusTone(check);
    if (tone === "pass") passed += 1;
    else if (tone === "fail") failed += 1;
    else if (tone === "pending") pending += 1;
  }
  return { total: checks.length, passed, failed, pending };
}

export function canSaveQueuedEdit(draft: string, original: string, busy: boolean): boolean {
  if (busy) return false;
  const trimmed = draft.trim();
  return trimmed.length > 0 && trimmed !== original.trim();
}

export function canSubmitCommit(message: string, busy: boolean): boolean {
  if (busy) return false;
  return message.trim().length > 0;
}
