import { describe, expect, it } from "bun:test";
import {
  canMergePr,
  canSaveQueuedEdit,
  canSubmitCommit,
  canSubmitPrReview,
  checkStatusLabel,
  checkStatusTone,
  formatGhAuthSummary,
  formatPushTargetLabel,
  overallChecksTone,
  summarizeChecks,
} from "../src/workspace/checksModel";

describe("checks model", () => {
  it("classifies states ahead of gh buckets, including action required and skipped", () => {
    expect(checkStatusTone({ bucket: "pass", state: "SUCCESS" })).toBe("pass");
    expect(checkStatusLabel({ bucket: "pass", state: "SUCCESS" })).toBe("Passed");

    expect(checkStatusTone({ bucket: "fail", state: "FAILURE" })).toBe("fail");
    expect(checkStatusLabel({ bucket: "fail", state: "FAILURE" })).toBe("Failed");

    expect(checkStatusTone({ bucket: "pending", state: "IN_PROGRESS" })).toBe("pending");
    expect(checkStatusLabel({ bucket: "pending", state: "IN_PROGRESS" })).toBe("In progress");

    // gh buckets ACTION_REQUIRED as fail, but the run waits on a human.
    expect(checkStatusTone({ bucket: "fail", state: "ACTION_REQUIRED" })).toBe("action");
    expect(checkStatusLabel({ bucket: "fail", state: "ACTION_REQUIRED" })).toBe(
      "Action required",
    );

    // gh buckets STALE as pending, but the run never finishes on its own.
    expect(checkStatusTone({ bucket: "pending", state: "STALE" })).toBe("fail");
    expect(checkStatusLabel({ bucket: "pending", state: "STALE" })).toBe("Stale");

    expect(checkStatusTone({ bucket: "cancel", state: "CANCELLED" })).toBe("cancelled");
    expect(checkStatusLabel({ bucket: "cancel", state: "CANCELLED" })).toBe("Cancelled");

    // Skipped counts as passing, matching Orca's provider summary.
    expect(checkStatusTone({ bucket: "skipping", state: "SKIPPED" })).toBe("pass");
    expect(checkStatusLabel({ bucket: "skipping", state: "SKIPPED" })).toBe("Skipped");

    expect(checkStatusTone({ bucket: "skipping", state: "NEUTRAL" })).toBe("neutral");
    expect(checkStatusLabel({ bucket: "skipping", state: "NEUTRAL" })).toBe("Neutral");
    expect(checkStatusTone({ bucket: "skipping", state: "MANUAL" })).toBe("neutral");
    expect(checkStatusLabel({ bucket: "skipping", state: "MANUAL" })).toBe("Neutral");
    expect(checkStatusTone({ bucket: "pending", state: "WAITING_FOR_RESOURCE" })).toBe("pending");
    expect(checkStatusLabel({ bucket: "pending", state: "WAITING_FOR_RESOURCE" })).toBe("Pending");
    expect(checkStatusTone({ bucket: "cancel", state: "CANCELING" })).toBe("cancelled");
    expect(checkStatusLabel({ bucket: "skipping", state: "" })).toBe("Skipped");
  });

  it("summarizes mixed check outcomes with Orca's check counts", () => {
    const summary = summarizeChecks([
      { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
      { name: "unit", bucket: "fail", state: "FAILURE", description: null, link: null },
      { name: "e2e", bucket: "pending", state: "QUEUED", description: null, link: null },
      { name: "docs", bucket: "skipping", state: "SKIPPED", description: null, link: null },
      { name: "deploy", bucket: "fail", state: "ACTION_REQUIRED", description: null, link: null },
      { name: "nightly", bucket: "cancel", state: "CANCELLED", description: null, link: null },
      { name: "matrix", bucket: "pending", state: "STALE", description: null, link: null },
      { name: "unknown", bucket: "skipping", state: "NEUTRAL", description: null, link: null },
    ]);
    expect(summary).toEqual({
      total: 8,
      passed: 2,
      failed: 2,
      cancelled: 1,
      actionRequired: 1,
      pending: 1,
      neutral: 1,
    });
    expect(overallChecksTone(undefined)).toBeNull();
    expect(overallChecksTone([])).toBeNull();
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
      ]),
    ).toBe("pass");
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "e2e", bucket: "pending", state: "QUEUED", description: null, link: null },
      ]),
    ).toBe("pending");
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "docs", bucket: "skipping", state: "SKIPPED", description: null, link: null },
      ]),
    ).toBe("pass");
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "deploy", bucket: "fail", state: "ACTION_REQUIRED", description: null, link: null },
      ]),
    ).toBe("pending");
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "nightly", bucket: "cancel", state: "CANCELLED", description: null, link: null },
      ]),
    ).toBe("fail");
    // A cancelled check never outranks one that is still running, so the dot
    // matches the Tasks table rollup in src/tasks.rs.
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "nightly", bucket: "cancel", state: "CANCELLED", description: null, link: null },
        { name: "e2e", bucket: "pending", state: "IN_PROGRESS", description: null, link: null },
      ]),
    ).toBe("pending");
    expect(
      overallChecksTone([
        { name: "deploy", bucket: "fail", state: "ACTION_REQUIRED", description: null, link: null },
        { name: "nightly", bucket: "cancel", state: "CANCELLED", description: null, link: null },
      ]),
    ).toBe("pending");
    expect(
      overallChecksTone([
        { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
        { name: "e2e", bucket: "pending", state: "QUEUED", description: null, link: null },
        { name: "unit", bucket: "fail", state: "FAILURE", description: null, link: null },
      ]),
    ).toBe("fail");
  });

  it("gates queued follow-up edits and commit messages", () => {
    expect(canSaveQueuedEdit("updated follow-up", "original", false)).toBe(true);
    expect(canSaveQueuedEdit("  original  ", "original", false)).toBe(false);
    expect(canSaveQueuedEdit("   ", "original", false)).toBe(false);
    expect(canSaveQueuedEdit("updated", "original", true)).toBe(false);

    expect(canSubmitCommit("feat: add checks", false)).toBe(true);
    expect(canSubmitCommit("   ", false)).toBe(false);
    expect(canSubmitCommit("feat: add checks", true)).toBe(false);
  });

  it("formats GitHub auth summaries and push targets", () => {
    expect(
      formatGhAuthSummary({
        installed: true,
        authenticated: true,
        host: "github.com",
        account: "billy-enrizky",
        detail: "Signed in as billy-enrizky on github.com",
      }),
    ).toBe("GitHub: billy-enrizky");
    expect(
      formatGhAuthSummary({
        installed: true,
        authenticated: false,
        host: null,
        account: null,
        detail: "GitHub CLI is not signed in.",
      }),
    ).toBe("GitHub CLI not signed in");
    expect(
      formatGhAuthSummary({
        installed: false,
        authenticated: false,
        host: null,
        account: null,
        detail: "GitHub CLI (gh) is not installed.",
      }),
    ).toBe("GitHub CLI not installed");

    expect(
      formatPushTargetLabel({
        remote: "origin",
        local_branch: "feat/demo",
        remote_branch: "feat/demo",
        upstream: false,
        ahead: 2,
        behind: 0,
      }),
    ).toBe("origin/feat/demo (new upstream)");
    expect(
      formatPushTargetLabel({
        remote: "origin",
        local_branch: "main",
        remote_branch: "main",
        upstream: true,
        ahead: 3,
        behind: 0,
      }),
    ).toBe("origin/main (3 ahead)");
  });

  it("gates pull request reviews and merges", () => {
    expect(canSubmitPrReview("approve", "", false)).toBe(true);
    expect(canSubmitPrReview("comment", "", false)).toBe(false);
    expect(canSubmitPrReview("comment", "looks good", false)).toBe(true);
    expect(canSubmitPrReview("request-changes", "   ", false)).toBe(false);
    expect(canSubmitPrReview("request-changes", "please fix lint", false)).toBe(true);
    expect(canSubmitPrReview("approve", "", true)).toBe(false);

    const openPr = {
      number: 34,
      title: "Wire checks",
      url: "https://github.com/billy-enrizky/baton/pull/34",
      state: "OPEN",
      mergeable: "MERGEABLE",
      head_ref: "feat/checks",
      draft: false,
    };
    expect(canMergePr(openPr, false)).toBe(true);
    expect(canMergePr({ ...openPr, mergeable: "CONFLICTING" }, false)).toBe(false);
    expect(canMergePr({ ...openPr, state: "MERGED" }, false)).toBe(false);
    expect(canMergePr(openPr, true)).toBe(false);
    expect(canMergePr(null, false)).toBe(false);
  });
});
