import type { GitBranchList } from "./catalog";

export type BranchRow =
  | {
      kind: "local";
      name: string;
      current: boolean;
      upstream: string | null;
      committedAt: number | null;
    }
  | {
      kind: "remote";
      name: string;
      localName: string;
      committedAt: number | null;
    }
  | {
      kind: "create";
      name: string;
    };

export type BranchBlockers = {
  /** Plain-English reason every switch except the current row is unavailable. */
  blocker: string | null;
  /** True when only checked-out switches are blocked and a new branch may still start at HEAD. */
  dirtyOnly: boolean;
};

export const BRANCH_ROW_LIMIT = 50;

/// The branch-name rules Orca's branch picker applies before it offers a
/// create row, matching git's ref-name restrictions.
export function branchNameValid(name: string): boolean {
  return (
    name.length > 0 &&
    name.length <= 200 &&
    name !== "@" &&
    name !== "HEAD" &&
    !name.startsWith("-") &&
    !name.startsWith("/") &&
    !name.endsWith("/") &&
    !name.endsWith(".") &&
    !/[\x20~^:?*[\\]/.test(name) &&
    !Array.from(name).some((character) => {
      const code = character.charCodeAt(0);
      return code < 32 || code === 127;
    }) &&
    !name.includes("..") &&
    !name.includes("@{") &&
    !name
      .split("/")
      .some(
        (part) =>
          !part ||
          part !== part.trim() ||
          part.startsWith(".") ||
          part.endsWith(".lock"),
      )
  );
}

function branchRank(name: string, needle: string, current: boolean): number {
  if (current) return 0;
  if (!needle) return 1;
  const label = name.toLowerCase();
  if (label === needle) return 1;
  if (label.startsWith(needle)) return 2;
  if (label.includes(needle)) return 3;
  return 4;
}

export function branchRows(list: GitBranchList | null, query: string): BranchRow[] {
  if (!list) return [];
  const trimmed = query.trim();
  const needle = trimmed.toLowerCase();
  const currentName = list.current;
  const localNames = new Set(list.branches.map((entry) => entry.name));
  const local: BranchRow[] = list.branches
    .map((entry, index) => ({ entry, index }))
    .filter(({ entry }) => !needle || entry.name.toLowerCase().includes(needle))
    .sort((left, right) => {
      const delta =
        branchRank(left.entry.name, needle, left.entry.name === currentName) -
        branchRank(right.entry.name, needle, right.entry.name === currentName);
      return delta !== 0 ? delta : left.index - right.index;
    })
    .map(({ entry }) => ({
      kind: "local" as const,
      name: entry.name,
      current: currentName !== null && entry.name === currentName,
      upstream: entry.upstream,
      committedAt: entry.committed_at,
    }));
  const remote: BranchRow[] = list.remotes
    .filter(
      (entry) =>
        !localNames.has(entry.local_name) && entry.local_name !== currentName,
    )
    .map((entry) => ({
      kind: "remote" as const,
      name: entry.name,
      localName: entry.local_name,
      committedAt: entry.committed_at,
    }));
  const canCreate =
    trimmed.length > 0 &&
    branchNameValid(trimmed) &&
    !localNames.has(trimmed) &&
    !list.remotes.some((entry) => entry.local_name === trimmed) &&
    trimmed !== currentName;
  const rows = [...local, ...remote].slice(
    0,
    canCreate ? BRANCH_ROW_LIMIT - 1 : BRANCH_ROW_LIMIT,
  );
  if (canCreate) rows.push({ kind: "create", name: trimmed });
  return rows;
}

function changedFileMessage(count: number): string {
  return count === 1
    ? "Commit or discard 1 changed file before switching branches."
    : `Commit or discard ${count} changed files before switching branches.`;
}

/// Mirrors the blockers the Orca workspace branch picker applies: a running
/// turn, unreadable or conflicting status block everything, and a dirty
/// worktree blocks checked-out switches but still allows a branch at HEAD.
export function branchBlockers(
  list: GitBranchList | null,
  turnBlocker: string | null = null,
): BranchBlockers {
  if (turnBlocker) return { blocker: turnBlocker, dirtyOnly: false };
  if (!list || !list.is_repo) return { blocker: null, dirtyOnly: false };
  if (list.status_error) {
    return {
      blocker: "Couldn't read this checkout's changes. Try reopening this menu.",
      dirtyOnly: false,
    };
  }
  if (list.operation) {
    return {
      blocker: `Finish or abort the ${list.operation} before switching branches.`,
      dirtyOnly: false,
    };
  }
  if (list.conflicts) {
    return { blocker: "Resolve the conflicts before switching branches.", dirtyOnly: false };
  }
  if (list.changed_files > 0) {
    return { blocker: changedFileMessage(list.changed_files), dirtyOnly: true };
  }
  return { blocker: null, dirtyOnly: false };
}

export function branchRowBlocked(
  row: BranchRow,
  blockers: BranchBlockers,
  busy: boolean,
): boolean {
  if (row.kind === "local" && row.current) return false;
  if (busy) return true;
  if (!blockers.blocker) return false;
  return !(blockers.dirtyOnly && row.kind === "create");
}

export function branchSwitchNotice(result: {
  branch: string;
  created: boolean;
}): string {
  return result.created
    ? `Created branch ${result.branch}.`
    : `Switched to branch ${result.branch}.`;
}

export function branchRowKey(row: BranchRow): string {
  return row.kind === "local"
    ? `local:${row.name}`
    : row.kind === "remote"
      ? `remote:${row.name}`
      : `create:${row.name}`;
}
