import type {
  GhAuthStatus,
  GitCheckRow,
  GitChecksReport,
  GitPrReviewAction,
  GitPushTarget,
} from "./catalog";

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

export function overallChecksTone(
  checks: readonly GitCheckRow[] | undefined,
): "pass" | "fail" | "pending" | null {
  if (!checks || checks.length === 0) return null;
  let hasPending = false;
  let hasPass = false;
  for (const check of checks) {
    const tone = checkStatusTone(check);
    if (tone === "fail") return "fail";
    if (tone === "pending") hasPending = true;
    else if (tone === "pass") hasPass = true;
  }
  if (hasPending) return "pending";
  if (hasPass) return "pass";
  return null;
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

export function formatGhAuthSummary(auth: GhAuthStatus): string {
  if (!auth.installed) return "GitHub CLI not installed";
  if (!auth.authenticated) return "GitHub CLI not signed in";
  if (auth.account) return `GitHub: ${auth.account}`;
  return "GitHub CLI signed in";
}

export function formatPushTargetLabel(target: GitPushTarget): string {
  const ref = `${target.remote}/${target.remote_branch}`;
  if (!target.upstream) return `${ref} (new upstream)`;
  if (target.behind > 0 && target.ahead > 0) {
    return `${ref} (${target.ahead} ahead, ${target.behind} behind)`;
  }
  if (target.behind > 0) return `${ref} (${target.behind} behind)`;
  if (target.ahead > 0) return `${ref} (${target.ahead} ahead)`;
  return `${ref} (up to date)`;
}

export function canSubmitPrReview(
  action: GitPrReviewAction,
  body: string,
  busy: boolean,
): boolean {
  if (busy) return false;
  if (action === "approve") return true;
  return body.trim().length > 0;
}

export function canMergePr(pr: GitChecksReport["pr"], busy: boolean): boolean {
  if (busy || !pr) return false;
  if (pr.state.trim().toUpperCase() !== "OPEN") return false;
  if (pr.mergeable?.trim().toUpperCase() === "CONFLICTING") return false;
  return true;
}
