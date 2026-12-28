import { describe, expect, test } from "bun:test";
import {
  branchBlockers,
  branchNameValid,
  branchRowBlocked,
  branchRows,
  branchSwitchNotice,
} from "../src/workspace/branchModel";
import type { GitBranchList } from "../src/workspace/catalog";

const list: GitBranchList = {
  cwd: "/repo",
  is_repo: true,
  current: "main",
  detached: false,
  branches: [
    { name: "main", current: true, upstream: "origin/main", committed_at: 30 },
    { name: "feature/checkout", current: false, upstream: null, committed_at: 20 },
    { name: "release/1.2", current: false, upstream: "origin/release/1.2", committed_at: 10 },
  ],
  remotes: [
    { name: "origin/feature/checkout", local_name: "feature/checkout", committed_at: 20 },
    { name: "origin/topic-new", local_name: "topic-new", committed_at: 5 },
  ],
  changed_files: 0,
  operation: null,
  conflicts: false,
  status_error: null,
  error: null,
};

function currentRow(source: GitBranchList) {
  return branchRows(source, "").find(
    (row) => row.kind === "local" && row.current,
  )!;
}

describe("branch model", () => {
  test("validates branch names with the Orca picker rules", () => {
    for (const name of ["feature", "feature/two", "fix-123", "release/1.2"]) {
      expect(branchNameValid(name)).toBe(true);
    }
    for (const name of [
      "",
      " ",
      "-force",
      "/lead",
      "trail/",
      "end.",
      "bad name",
      "a..b",
      "a@{b}",
      "repo.lock",
      "HEAD",
      "@",
      "a~b",
      "a^b",
      "a:b",
      "a?b",
      "a*b",
      "a[b",
      "a\\b",
      "a\tb",
    ]) {
      expect(branchNameValid(name)).toBe(false);
    }
  });

  test("lists local rows, hides remote copies, and offers create only for new valid names", () => {
    const rows = branchRows(list, "");
    expect(rows.map((row) => row.name)).toEqual([
      "main",
      "feature/checkout",
      "release/1.2",
      "origin/topic-new",
    ]);
    expect(rows[0]).toMatchObject({
      kind: "local",
      name: "main",
      current: true,
      upstream: "origin/main",
    });
    expect(
      rows.some(
        (row) => row.kind === "remote" && row.name === "origin/feature/checkout",
      ),
    ).toBe(false);
    expect(rows.some((row) => row.kind === "create")).toBe(false);

    const searched = branchRows(list, "topic");
    expect(searched.at(-1)).toEqual({ kind: "create", name: "topic" });
    const remote = branchRows(list, "topic-new");
    expect(remote.map((row) => row.kind)).toEqual(["remote"]);
    expect(remote[0]).toMatchObject({
      kind: "remote",
      name: "origin/topic-new",
      localName: "topic-new",
    });

    const existing = branchRows(list, "main");
    expect(existing.filter((row) => row.kind === "create")).toEqual([]);
    expect(existing[0]).toMatchObject({ kind: "local", name: "main", current: true });
  });

  test("ranks exact then prefix then contains after the current row", () => {
    const rows = branchRows(
      {
        ...list,
        branches: [
          { name: "main", current: true, upstream: null, committed_at: 30 },
          { name: "my-feature", current: false, upstream: null, committed_at: 20 },
          { name: "feature", current: false, upstream: null, committed_at: 10 },
          { name: "feature/one", current: false, upstream: null, committed_at: 5 },
        ],
        remotes: [],
      },
      "feature",
    );
    expect(rows.map((row) => row.name)).toEqual(["feature", "feature/one", "my-feature"]);
    expect(branchRows(null, "feature")).toEqual([]);
    expect(
      branchRows({ ...list, current: null, detached: true }, "").some(
        (row) => row.kind === "local" && row.current,
      ),
    ).toBe(false);
  });

  test("carries committed times onto local and remote rows", () => {
    const rows = branchRows(list, "");
    expect(rows[0]).toMatchObject({ kind: "local", name: "main", committedAt: 30 });
    expect(rows[1]).toMatchObject({ kind: "local", name: "feature/checkout", committedAt: 20 });
    const remote = branchRows(list, "topic-new")[0];
    expect(remote).toMatchObject({ kind: "remote", committedAt: 5 });
    expect(
      branchRows(list, "brand-new").at(-1),
    ).toEqual({ kind: "create", name: "brand-new" });
  });

  test("mirrors the Orca blockers for turns, status, conflicts, and dirty worktrees", () => {
    expect(branchBlockers(list, "Wait for this chat's turn to finish.")).toEqual({
      blocker: "Wait for this chat's turn to finish.",
      dirtyOnly: false,
    });
    expect(branchBlockers({ ...list, status_error: "not a repo" }, null)).toEqual({
      blocker: "Couldn't read this checkout's changes. Try reopening this menu.",
      dirtyOnly: false,
    });
    expect(branchBlockers({ ...list, operation: "merge" }, null)).toEqual({
      blocker: "Finish or abort the merge before switching branches.",
      dirtyOnly: false,
    });
    expect(branchBlockers({ ...list, conflicts: true }, null)).toEqual({
      blocker: "Resolve the conflicts before switching branches.",
      dirtyOnly: false,
    });
    const dirty = branchBlockers({ ...list, changed_files: 1 }, null);
    expect(dirty).toEqual({
      blocker: "Commit or discard 1 changed file before switching branches.",
      dirtyOnly: true,
    });
    expect(branchBlockers({ ...list, changed_files: 3 }, null).blocker).toBe(
      "Commit or discard 3 changed files before switching branches.",
    );
    expect(branchBlockers({ ...list, is_repo: false }, null)).toEqual({
      blocker: null,
      dirtyOnly: false,
    });

    const create = branchRows(list, "brand-new").at(-1)!;
    const otherLocal = branchRows(list, "").find(
      (row) => row.kind === "local" && !row.current,
    )!;
    const remote = branchRows(list, "topic-new")[0]!;
    expect(branchRowBlocked(create, dirty, false)).toBe(false);
    expect(branchRowBlocked(otherLocal, dirty, false)).toBe(true);
    expect(branchRowBlocked(remote, dirty, false)).toBe(true);
    expect(branchRowBlocked(currentRow(list), dirty, false)).toBe(false);
    expect(branchRowBlocked(create, dirty, true)).toBe(true);
    const hard = branchBlockers({ ...list, operation: "rebase" }, null);
    expect(branchRowBlocked(create, hard, false)).toBe(true);
  });

  test("states a switch and a creation in plain language", () => {
    expect(branchSwitchNotice({ branch: "main", created: false })).toBe(
      "Switched to branch main.",
    );
    expect(branchSwitchNotice({ branch: "topic", created: true })).toBe(
      "Created branch topic.",
    );
  });
});
