import { describe, expect, test } from "bun:test";
import {
  filterTaskIssues,
  filterTaskPullRequests,
  pullRequestChecksLabel,
  pullRequestMergeLabel,
  pullRequestReviewLabel,
  pullRequestReviewersLabel,
  taskCounts,
  taskKey,
  taskPullRequestListingAvailable,
  taskStartLabel,
  type TaskReport,
} from "../src/workspace/tasks";

const report: TaskReport = {
  cwd: "/repo",
  repo: "example/repo",
  forge: "github",
  issues: [
    { number: 12, title: "Fix the parser", url: "https://example/12", state: "OPEN", labels: ["bug"] },
    { number: 7, title: "Add the task page", url: "https://example/7", state: "OPEN", labels: [] },
  ],
  gitlab: [
    { number: 21, title: "Fix the uploader", url: "https://gitlab.example/21", state: "opened", labels: ["backend"] },
  ],
  pull_requests: [
    {
      number: 34,
      title: "Wire the PR tab",
      url: "https://example/pull/34",
      state: "OPEN",
      draft: false,
      review: "approved",
      reviewers: ["maya"],
      checks: "passing",
      merge: "ready",
      updated_at: "2026-12-25T00:00:00Z",
    },
    {
      number: 33,
      title: "Draft parser",
      url: "https://example/pull/33",
      state: "OPEN",
      draft: true,
      review: "changes_requested",
      reviewers: ["lee", "rin", "sam"],
      checks: "failing",
      merge: "conflicts",
      updated_at: "2026-12-24T23:00:00Z",
    },
  ],
  pull_requests_error: null,
  linear: [
    { identifier: "ENG-3", title: "Ship the importer", url: "", state_name: "Todo", state_type: "unstarted" },
  ],
  github_error: null,
  gitlab_error: null,
  linear_error: null,
};

describe("task page helpers", () => {
  test("filters issues by a case-insensitive title match", () => {
    expect(filterTaskIssues(report.issues, "").length).toBe(2);
    expect(filterTaskIssues(report.issues, "PARSER").map((issue) => issue.number)).toEqual([12]);
    expect(filterTaskIssues(report.issues, "  ").length).toBe(2);
    expect(filterTaskIssues(report.linear, "importer").map((issue) => issue.identifier)).toEqual(["ENG-3"]);
    expect(filterTaskIssues(report.issues, "nothing").length).toBe(0);
  });

  test("filters pull requests by title, number, and reviewer", () => {
    const pullRequests = report.pull_requests ?? [];
    expect(filterTaskPullRequests(pullRequests, "").length).toBe(2);
    expect(filterTaskPullRequests(pullRequests, "parser").map((pr) => pr.number)).toEqual([33]);
    expect(filterTaskPullRequests(pullRequests, "#34").map((pr) => pr.number)).toEqual([34]);
    expect(filterTaskPullRequests(pullRequests, "RIN").map((pr) => pr.number)).toEqual([33]);
    expect(filterTaskPullRequests(pullRequests, "nothing").length).toBe(0);
  });

  test("counts every source and handles a missing report", () => {
    expect(taskCounts(report)).toEqual({ pullRequests: 2, github: 2, gitlab: 1, linear: 1 });
    expect(taskCounts(null)).toEqual({ pullRequests: 0, github: 0, gitlab: 0, linear: 0 });
    expect(filterTaskIssues(report.gitlab, "uploader").map((issue) => issue.number)).toEqual([21]);
  });

  test("distinguishes an old host without a pull request listing", () => {
    const {
      forge: _forge,
      pull_requests: _pullRequests,
      pull_requests_error: _pullRequestsError,
      ...legacy
    } = report;
    expect(taskPullRequestListingAvailable(report)).toBe(true);
    expect(taskPullRequestListingAvailable(legacy)).toBe(false);
    expect(taskPullRequestListingAvailable(null)).toBe(false);
    expect(
      taskPullRequestListingAvailable({
        ...report,
        pull_requests: [],
        pull_requests_error: "gh failed",
      }),
    ).toBe(true);
  });

  test("renders review, checks, and merge labels without inventing a state", () => {
    expect(pullRequestReviewLabel("approved")).toBe("Approved");
    expect(pullRequestReviewLabel("changes_requested")).toBe("Changes requested");
    expect(pullRequestReviewLabel("review_required")).toBe("Approval required");
    expect(pullRequestReviewLabel("none")).toBe("No reviewers");
    expect(pullRequestReviewLabel("none", 1)).toBe("No review decision");
    expect(pullRequestReviewLabel("unexpected")).toBe("No reviewers");
    expect(pullRequestReviewLabel("unexpected", 1)).toBe("No review decision");
    expect(pullRequestReviewersLabel([])).toBe("");
    expect(pullRequestReviewersLabel(["maya", "lee"])).toBe("maya, lee");
    expect(pullRequestReviewersLabel(["maya", "lee", "rin"])).toBe("maya, lee +1");
    expect(pullRequestChecksLabel("passing")).toBe("Passing");
    expect(pullRequestChecksLabel("failing")).toBe("Failing");
    expect(pullRequestChecksLabel("pending")).toBe("Pending");
    expect(pullRequestChecksLabel("action_required")).toBe("Action required");
    expect(pullRequestChecksLabel("cancelled")).toBe("Cancelled");
    expect(pullRequestChecksLabel("neutral")).toBe("Neutral");
    expect(pullRequestChecksLabel("required")).toBe("Required");
    expect(pullRequestChecksLabel("none")).toBe("No checks");
    expect(pullRequestMergeLabel("ready")).toBe("Able to merge");
    expect(pullRequestMergeLabel("blocked")).toBe("Blocked");
    expect(pullRequestMergeLabel("conflicts")).toBe("Conflicts");
    expect(pullRequestMergeLabel("behind")).toBe("Behind");
    expect(pullRequestMergeLabel("checks_failing")).toBe("Checks failed");
    expect(pullRequestMergeLabel("checks_pending")).toBe("Checks pending");
    expect(pullRequestMergeLabel("checks_action_required")).toBe("Action required");
    expect(pullRequestMergeLabel("checks_cancelled")).toBe("Cancelled");
    expect(pullRequestMergeLabel("checks_required")).toBe("Checks must pass");
    expect(pullRequestMergeLabel("checking")).toBe("Checking");
    expect(pullRequestMergeLabel("review_required")).toBe("Approval required");
    expect(pullRequestMergeLabel("changes_requested")).toBe("Changes requested");
    expect(pullRequestMergeLabel("draft")).toBe("Draft");
    expect(pullRequestMergeLabel("unknown")).toBe("Merge");
  });

  test("names a start key and label per source", () => {
    expect(taskKey({ number: 12 })).toBe("github:12");
    expect(taskKey({ gitlab: 21 })).toBe("gitlab:21");
    expect(taskKey({ linear: "ENG-3" })).toBe("linear:ENG-3");
    expect(taskStartLabel({ number: 12 })).toBe("#12");
    expect(taskStartLabel({ gitlab: 21 })).toBe("#21");
    expect(taskStartLabel({ linear: "ENG-3" })).toBe("ENG-3");
  });
});
