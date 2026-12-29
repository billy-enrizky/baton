export type TaskForge = "github" | "gitlab";

export type TaskIssue = {
  number: number;
  title: string;
  url: string;
  state: string;
  labels: string[];
};

export type TaskPullRequest = {
  number: number;
  title: string;
  url: string;
  state: string;
  draft: boolean;
  review: string;
  reviewers: string[];
  checks: string;
  merge: string;
  updated_at: string;
};

export type LinearTaskIssue = {
  identifier: string;
  title: string;
  url: string;
  state_name: string;
  state_type: string;
};

export type TaskReport = {
  cwd: string;
  repo: string;
  forge?: TaskForge;
  issues: TaskIssue[];
  gitlab: TaskIssue[];
  pull_requests?: TaskPullRequest[];
  pull_requests_error?: string | null;
  linear: LinearTaskIssue[];
  github_error: string | null;
  gitlab_error: string | null;
  linear_error: string | null;
};

export type TaskStart = { number: number } | { gitlab: number } | { linear: string };

export function filterTaskIssues<T extends { title: string }>(issues: T[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return issues;
  return issues.filter((issue) => issue.title.toLowerCase().includes(needle));
}

export function filterTaskPullRequests(pullRequests: TaskPullRequest[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return pullRequests;
  return pullRequests.filter((pullRequest) => {
    const haystack = [
      pullRequest.title,
      `#${pullRequest.number}`,
      ...pullRequest.reviewers,
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  });
}

export function taskCounts(report: TaskReport | null) {
  return {
    pullRequests: report?.pull_requests?.length ?? 0,
    github: report?.issues.length ?? 0,
    gitlab: report?.gitlab.length ?? 0,
    linear: report?.linear.length ?? 0,
  };
}

export function taskPullRequestListingAvailable(report: TaskReport | null | undefined) {
  if (!report) return false;
  return Array.isArray(report.pull_requests) || report.pull_requests_error !== undefined;
}

export function pullRequestReviewLabel(
  review: string | null | undefined,
  reviewerCount = 0,
) {
  switch (review) {
    case "approved":
      return "Approved";
    case "changes_requested":
      return "Changes requested";
    case "review_required":
      return "Approval required";
    default:
      return reviewerCount === 0 ? "No reviewers" : "No review decision";
  }
}

export function pullRequestReviewersLabel(reviewers: string[]) {
  const names = reviewers.map((name) => name.trim()).filter(Boolean);
  if (names.length === 0) return "";
  const visible = names.slice(0, 2).join(", ");
  return names.length > 2 ? `${visible} +${names.length - 2}` : visible;
}

export function pullRequestChecksLabel(checks: string | null | undefined) {
  switch (checks) {
    case "passing":
      return "Passing";
    case "failing":
      return "Failing";
    case "pending":
      return "Pending";
    case "action_required":
      return "Action required";
    case "cancelled":
      return "Cancelled";
    case "neutral":
      return "Neutral";
    case "required":
      return "Required";
    default:
      return "No checks";
  }
}

export function pullRequestMergeLabel(merge: string | null | undefined) {
  switch (merge) {
    case "ready":
      return "Able to merge";
    case "blocked":
      return "Blocked";
    case "conflicts":
      return "Conflicts";
    case "behind":
      return "Behind";
    case "checks_failing":
      return "Checks failed";
    case "checks_pending":
      return "Checks pending";
    case "checks_action_required":
      return "Action required";
    case "checks_cancelled":
      return "Cancelled";
    case "checks_required":
      return "Checks must pass";
    case "checking":
      return "Checking";
    case "review_required":
      return "Approval required";
    case "changes_requested":
      return "Changes requested";
    case "draft":
      return "Draft";
    default:
      return "Merge";
  }
}

export function taskKey(target: TaskStart) {
  if ("number" in target) return `github:${target.number}`;
  if ("gitlab" in target) return `gitlab:${target.gitlab}`;
  return `linear:${target.linear}`;
}

export function taskStartLabel(target: TaskStart) {
  if ("number" in target) return `#${target.number}`;
  if ("gitlab" in target) return `#${target.gitlab}`;
  return target.linear;
}
