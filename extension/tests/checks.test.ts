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
  it("maps pass, fail, pending, and neutral check buckets", () => {
    expect(checkStatusTone({ bucket: "pass", state: "SUCCESS" })).toBe("pass");
    expect(checkStatusLabel({ bucket: "pass", state: "SUCCESS" })).toBe("Passed");

    expect(checkStatusTone({ bucket: "fail", state: "FAILURE" })).toBe("fail");
    expect(checkStatusLabel({ bucket: "fail", state: "FAILURE" })).toBe("Failed");

    expect(checkStatusTone({ bucket: "pending", state: "IN_PROGRESS" })).toBe("pending");
    expect(checkStatusLabel({ bucket: "pending", state: "IN_PROGRESS" })).toBe("Pending");

    expect(checkStatusTone({ bucket: "skipping", state: "SKIPPED" })).toBe("neutral");
    expect(checkStatusLabel({ bucket: "skipping", state: "SKIPPED" })).toBe("SKIPPED");
  });

  it("summarizes mixed check outcomes", () => {
    const summary = summarizeChecks([
      { name: "lint", bucket: "pass", state: "SUCCESS", description: null, link: null },
      { name: "unit", bucket: "fail", state: "FAILURE", description: null, link: null },
      { name: "e2e", bucket: "pending", state: "QUEUED", description: null, link: null },
      { name: "docs", bucket: "skipping", state: "SKIPPED", description: null, link: null },
    ]);
    expect(summary).toEqual({ total: 4, passed: 1, failed: 1, pending: 1 });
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
