import { describe, expect, it } from "bun:test";
import {
  canSaveQueuedEdit,
  canSubmitCommit,
  checkStatusLabel,
  checkStatusTone,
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
});
