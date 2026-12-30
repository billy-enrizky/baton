import type { Worktree } from "./catalog";
import { projectFolderName } from "./projects";

export type WorktreeOption = {
  path: string;
  label: string;
  detail: string;
  kind: "project" | "existing";
};

/// Project settings belong to the repository root, while a new thread can start
/// in one of its worktrees. The hint only applies while no thread is open, so
/// a linked worktree still reads and writes the project's own settings.
export function projectSettingsRoot(options: {
  threadRoot?: string | null;
  hint?: string;
  cwd?: string;
}): string {
  const threadRoot = options.threadRoot?.trim();
  if (threadRoot) return threadRoot;
  const hint = options.hint?.trim();
  if (hint) return hint;
  return options.cwd?.trim() ?? "";
}

function samePath(left: string, right: string) {
  const strip = (value: string) => value.trim().replace(/[\\/]+$/, "");
  return strip(left) === strip(right);
}

/// The project's own folder is always the first choice; linked worktrees come
/// after it as part of the same project.
export function worktreeOptions(project: string, worktrees: Worktree[]): WorktreeOption[] {
  const root = project.trim();
  if (!root) return [];
  const main = worktrees.find((entry) => samePath(entry.path, root));
  const options: WorktreeOption[] = [
    {
      path: root,
      label: "Project folder",
      detail: main?.branch?.trim() || root,
      kind: "project",
    },
  ];
  for (const worktree of worktrees) {
    if (samePath(worktree.path, root)) continue;
    options.push({
      path: worktree.path,
      label:
        worktree.branch?.trim() ||
        projectFolderName(worktree.path) ||
        "Worktree",
      detail: worktree.path,
      kind: "existing",
    });
  }
  return options;
}

/// Mirrors git's ref-name rules closely enough to explain the common mistakes
/// before the host runs `git worktree add`.
export function branchNameProblem(branch: string): string | null {
  const trimmed = branch.trim();
  if (!trimmed) return "Enter a branch name.";
  if (trimmed.length > 120) return "Use a shorter branch name.";
  if (
    Array.from(trimmed).some((character) => {
      const code = character.codePointAt(0) ?? 0;
      return code < 0x20 || code === 0x7f;
    })
  ) {
    return "Use a valid branch name.";
  }
  if (trimmed.startsWith("-")) return "Branch names cannot start with a dash.";
  if (/\s/.test(trimmed)) return "Branch names cannot contain spaces.";
  if (trimmed === "@" || trimmed.includes("..") || trimmed.includes("@{") || trimmed.includes("//")) {
    return "Use a valid branch name.";
  }
  if (["~", "^", ":", "?", "*", "[", "\\"].some((character) => trimmed.includes(character))) {
    return "Use a valid branch name.";
  }
  if (trimmed.startsWith("/") || trimmed.endsWith("/") || trimmed.endsWith(".") || trimmed.endsWith(".lock")) {
    return "Use a valid branch name.";
  }
  return null;
}

export function validBranchName(branch: string): boolean {
  return branchNameProblem(branch) === null;
}

export function newThreadActionLabel(options: {
  newWorktree: boolean;
  busy: boolean;
}): string {
  if (options.busy) return options.newWorktree ? "Creating worktree..." : "Starting...";
  return options.newWorktree ? "Create worktree" : "Start thread";
}
