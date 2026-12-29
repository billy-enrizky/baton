/// Threads read as children of their project, so the sidebar lists them inside
/// a project group instead of a flat list that repeats the project per row.
export type ProjectThreadGroup<T> = {
  cwd: string;
  label: string;
  threads: T[];
};

/// Group order follows the first thread seen, which is the host's recency
/// order, and the working threads of each project rise to the top of it.
export function groupThreadsByProject<T extends { cwd: string; running_turns: number }>(
  threads: T[],
  labelFor: (cwd: string) => string,
): ProjectThreadGroup<T>[] {
  const groups = new Map<string, ProjectThreadGroup<T>>();
  for (const thread of threads) {
    let group = groups.get(thread.cwd);
    if (!group) {
      group = { cwd: thread.cwd, label: labelFor(thread.cwd), threads: [] };
      groups.set(thread.cwd, group);
    }
    group.threads.push(thread);
  }
  for (const group of groups.values()) {
    group.threads = [
      ...group.threads.filter((thread) => thread.running_turns > 0),
      ...group.threads.filter((thread) => thread.running_turns === 0),
    ];
  }
  return [...groups.values()];
}
