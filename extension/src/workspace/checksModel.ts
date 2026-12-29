import type {
  GhAuthStatus,
  GitCheckRow,
  GitChecksReport,
  GitPrReviewAction,
  GitPushTarget,
} from "./catalog";

export type CheckStatusTone =
  | "pass"
  | "fail"
  | "pending"
  | "neutral"
  | "action"
  | "cancelled";

export type CheckOutcome = "passed" | "failed" | "pending" | "neutral";

/// Orca's provider-neutral verdicts. `gh pr checks` buckets ACTION_REQUIRED as
/// fail and STALE as pending, so the state wins before the bucket.
const FAILED_STATES = new Set([
  "failure",
  "failed",
  "error",
  "startup_failure",
  "timed_out",
  "cancelled",
  "canceled",
  "canceling",
  "stale",
]);
const PASSED_STATES = new Set(["success", "succeeded", "passed", "skipped"]);
const NEUTRAL_STATES = new Set(["neutral", "completed", "manual"]);
const PENDING_STATES = new Set([
  "pending",
  "queued",
  "in_progress",
  "running",
  "requested",
  "waiting",
  "waiting_for_callback",
  "waiting_for_resource",
  "preparing",
  "created",
  "scheduled",
  "expected",
]);

function checkState(check: Pick<GitCheckRow, "bucket" | "state">) {
  return {
    bucket: check.bucket.trim().toLowerCase(),
    state: check.state.trim().toLowerCase(),
  };
}

/// One verdict for one check, shared by the pill and the summary.
export function checkOutcome(
  check: Pick<GitCheckRow, "bucket" | "state">,
): CheckOutcome {
  const { bucket, state } = checkState(check);
  if (FAILED_STATES.has(state)) return "failed";
  if (state === "action_required") return "pending";
  if (NEUTRAL_STATES.has(state)) return "neutral";
  if (PASSED_STATES.has(state)) return "passed";
  if (PENDING_STATES.has(state)) return "pending";
  if (bucket === "pass") return "passed";
  if (bucket === "fail" || bucket === "cancel") return "failed";
  if (bucket === "pending") return "pending";
  if (bucket === "skipping") return "passed";
  return "neutral";
}

export function checkStatusTone(
  check: Pick<GitCheckRow, "bucket" | "state">,
): CheckStatusTone {
  const { state } = checkState(check);
  const outcome = checkOutcome(check);
  if (outcome === "passed") return "pass";
  if (outcome === "failed") {
    return state === "cancelled" || state === "canceled" || state === "canceling"
      ? "cancelled"
      : "fail";
  }
  if (outcome === "pending") {
    return state === "action_required" ? "action" : "pending";
  }
  return "neutral";
}

export function checkStatusLabel(
  check: Pick<GitCheckRow, "bucket" | "state">,
): string {
  const { bucket, state } = checkState(check);
  switch (state) {
    case "success":
    case "succeeded":
    case "passed":
      return "Passed";
    case "failure":
    case "failed":
    case "error":
    case "startup_failure":
      return "Failed";
    case "timed_out":
      return "Timed out";
    case "stale":
      return "Stale";
    case "cancelled":
    case "canceled":
    case "canceling":
      return "Cancelled";
    case "action_required":
      return "Action required";
    case "skipped":
      return "Skipped";
    case "neutral":
    case "completed":
    case "manual":
      return "Neutral";
    case "queued":
      return "Queued";
    case "in_progress":
    case "running":
      return "In progress";
    case "pending":
    case "requested":
    case "waiting":
    case "expected":
      return "Pending";
    default: {
      const outcome = checkOutcome(check);
      if (outcome === "passed") return bucket === "skipping" ? "Skipped" : "Passed";
      if (outcome === "failed") return "Failed";
      if (outcome === "pending") return "Pending";
      const cleaned = check.state.trim();
      return cleaned || "Unresolved";
    }
  }
}

export type CheckSummary = {
  total: number;
  passed: number;
  failed: number;
  cancelled: number;
  actionRequired: number;
  pending: number;
  neutral: number;
};

/// The Checks header shares Orca's buckets: skipped counts as passing,
/// cancelled stays out of failing, and approval-gated checks get their own
/// action-required count instead of reading as failures or plain pending.
export function summarizeChecks(checks: GitCheckRow[]): CheckSummary {
  let passed = 0;
  let failed = 0;
  let cancelled = 0;
  let actionRequired = 0;
  let pending = 0;
  let neutral = 0;
  for (const check of checks) {
    const outcome = checkOutcome(check);
    const tone = checkStatusTone(check);
    if (outcome === "passed") passed += 1;
    else if (outcome === "failed") {
      if (tone === "cancelled") cancelled += 1;
      else failed += 1;
    } else if (outcome === "pending") {
      if (tone === "action") actionRequired += 1;
      else pending += 1;
    } else neutral += 1;
  }
  return {
    total: checks.length,
    passed,
    failed,
    cancelled,
    actionRequired,
    pending,
    neutral,
  };
}

/// Orca's rollup order: failing, then pending or action required, then
/// cancelled, then passing, and no dot when every check is unresolved. A
/// cancelled check does not outrank one that is still running, matching the
/// Tasks table rollup.
export function overallChecksTone(
  checks: readonly GitCheckRow[] | undefined,
): "pass" | "fail" | "pending" | null {
  if (!checks || checks.length === 0) return null;
  let hasPending = false;
  let hasCancelled = false;
  let hasPass = false;
  for (const check of checks) {
    const tone = checkStatusTone(check);
    if (tone === "fail") return "fail";
    if (tone === "cancelled") hasCancelled = true;
    else if (tone === "pending" || tone === "action") hasPending = true;
    else if (tone === "pass") hasPass = true;
  }
  if (hasPending) return "pending";
  if (hasCancelled) return "fail";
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
