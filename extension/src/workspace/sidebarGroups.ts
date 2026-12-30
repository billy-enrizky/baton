/// Threads read as children of their project, so the sidebar lists them inside
/// a project group instead of a flat list that repeats the project per row.
export type ProjectThreadGroup<T> = {
  cwd: string;
  label: string;
  threads: T[];
};

/// A thread's worktree is part of its project: the host names the repository
/// identity root, so a thread started in a linked worktree joins the same
/// group as the main checkout.
export function threadProjectRoot(thread: {
  cwd: string;
  project_root?: string | null;
}): string {
  return thread.project_root?.trim() || thread.cwd;
}

/// Group order follows the first thread seen, which is the host's recency
/// order, and the working threads of each project rise to the top of it.
export function groupThreadsByProject<
  T extends { cwd: string; project_root?: string | null; running_turns: number },
>(threads: T[], labelFor: (cwd: string) => string): ProjectThreadGroup<T>[] {
  const groups = new Map<string, ProjectThreadGroup<T>>();
  for (const thread of threads) {
    const root = threadProjectRoot(thread);
    let group = groups.get(root);
    if (!group) {
      group = { cwd: root, label: labelFor(root), threads: [] };
      groups.set(root, group);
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
