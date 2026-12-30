import { describe, expect, test } from "bun:test";
import type { Worktree } from "../src/workspace/catalog";
import {
  branchNameProblem,
  newThreadActionLabel,
  projectSettingsRoot,
  validBranchName,
  worktreeOptions,
} from "../src/workspace/newThreadModel";

const worktrees: Worktree[] = [
  { path: "/work/alpha", branch: "main", head: "abc123" },
  {
    path: "/home/.baton/worktrees/1234/feature-x",
    branch: "feature/x",
    head: "def456",
  },
];

describe("new thread worktree options", () => {
  test("lists the project folder first, then its linked worktrees", () => {
    const options = worktreeOptions("/work/alpha/", worktrees);
    expect(options).toEqual([
      {
        path: "/work/alpha/",
        label: "Project folder",
        detail: "main",
        kind: "project",
      },
      {
        path: "/home/.baton/worktrees/1234/feature-x",
        label: "feature/x",
        detail: "/home/.baton/worktrees/1234/feature-x",
        kind: "existing",
      },
    ]);
  });

  test("returns no options without a project", () => {
    expect(worktreeOptions("  ", worktrees)).toEqual([]);
  });
});

describe("branch name validation", () => {
  test("accepts ordinary branch names", () => {
    expect(validBranchName("feature/billing-audit")).toBe(true);
    expect(validBranchName("fix-2466")).toBe(true);
    expect(branchNameProblem("feature/x")).toBeNull();
  });

  test("explains the common git ref mistakes", () => {
    expect(branchNameProblem("")).toBe("Enter a branch name.");
    expect(branchNameProblem("bad branch")).toBe("Branch names cannot contain spaces.");
    expect(branchNameProblem("-dash")).toBe("Branch names cannot start with a dash.");
    expect(branchNameProblem("a..b")).toBe("Use a valid branch name.");
    expect(branchNameProblem("feature.lock")).toBe("Use a valid branch name.");
    expect(branchNameProblem("x".repeat(121))).toBe("Use a shorter branch name.");
  });
});

describe("new thread action label", () => {
  test("names the exact action in idle and busy states", () => {
    expect(newThreadActionLabel({ newWorktree: false, busy: false })).toBe("Start thread");
    expect(newThreadActionLabel({ newWorktree: false, busy: true })).toBe("Starting...");
    expect(newThreadActionLabel({ newWorktree: true, busy: false })).toBe("Create worktree");
    expect(newThreadActionLabel({ newWorktree: true, busy: true })).toBe(
      "Creating worktree...",
    );
  });
});

describe("project settings root", () => {
  test("prefers the open thread's project root over its worktree cwd", () => {
    expect(
      projectSettingsRoot({
        threadRoot: "/work/alpha",
        hint: "/work/beta",
        cwd: "/home/.baton/worktrees/1234/feature-x",
      }),
    ).toBe("/work/alpha");
  });

  test("keeps the picked project when a thread is about to start in a worktree", () => {
    expect(
      projectSettingsRoot({
        threadRoot: "",
        hint: "/work/alpha",
        cwd: "/home/.baton/worktrees/1234/feature-x",
      }),
    ).toBe("/work/alpha");
  });

  test("falls back to the working directory and tolerates empty input", () => {
    expect(projectSettingsRoot({ cwd: " /work/alpha " })).toBe("/work/alpha");
    expect(projectSettingsRoot({})).toBe("");
  });
});
