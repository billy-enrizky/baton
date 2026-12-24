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
  gitlab: TaskIssue[];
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

export function taskCounts(report: TaskReport | null) {
  return {
    github: report?.issues.length ?? 0,
    gitlab: report?.gitlab.length ?? 0,
    linear: report?.linear.length ?? 0,
  };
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
