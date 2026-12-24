export type TaskIssue = {
  number: number;
  title: string;
  url: string;
  state: string;
  labels: string[];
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
  issues: TaskIssue[];
  linear: LinearTaskIssue[];
  github_error: string | null;
  linear_error: string | null;
};

export type TaskStart = { number: number } | { linear: string };

export function filterTaskIssues<T extends { title: string }>(issues: T[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return issues;
  return issues.filter((issue) => issue.title.toLowerCase().includes(needle));
}

export function taskCounts(report: TaskReport | null) {
  return { github: report?.issues.length ?? 0, linear: report?.linear.length ?? 0 };
}

export function taskKey(target: TaskStart) {
  return "number" in target ? `github:${target.number}` : `linear:${target.linear}`;
}

export function taskStartLabel(target: TaskStart) {
  return "number" in target ? `#${target.number}` : target.linear;
}
