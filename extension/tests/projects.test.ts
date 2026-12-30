import { describe, expect, test } from "bun:test";
import {
  filterProjects,
  projectChoiceView,
  projectFolderName,
  projectInitials,
  projectParentPath,
} from "../src/workspace/projects";

const entries = [
  { cwd: "/work/baton", label: "baton", count: 3 },
  { cwd: "/work/site", label: "Baton site", count: 1 },
  { cwd: "/work/orca", label: "orca", count: 2 },
];

describe("project filter", () => {
  test("matches label and path case-insensitively", () => {
    expect(filterProjects(entries, "BATON").map((entry) => entry.cwd)).toEqual([
      "/work/baton",
      "/work/site",
    ]);
    expect(filterProjects(entries, "orca").map((entry) => entry.cwd)).toEqual([
      "/work/orca",
    ]);
    expect(filterProjects(entries, "/work/site").map((entry) => entry.cwd)).toEqual([
      "/work/site",
    ]);
    expect(filterProjects(entries, "  ")).toBe(entries);
    expect(filterProjects(entries, "missing")).toEqual([]);
  });
});

describe("project choice view", () => {
  test("asks for a folder until input resolves", () => {
    const idle = projectChoiceView(null, null, false);
    expect(idle.state).toBe("idle");
    expect(idle.canSubmit).toBe(false);
    const checking = projectChoiceView(null, null, true);
    expect(checking.state).toBe("checking");
    expect(checking.canSubmit).toBe(false);
  });

  test("labels existing folders, git repositories, and new folders", () => {
    const existing = projectChoiceView(
      { path: "/work/app", name: "app", exists: true, will_create: false, is_git: false },
      null,
      false,
    );
    expect(existing.state).toBe("existing");
    expect(existing.canSubmit).toBe(true);
    expect(existing.actionLabel).toBe("Open project");

    const git = projectChoiceView(
      { path: "/work/app", name: "app", exists: true, will_create: false, is_git: true },
      null,
      false,
    );
    expect(git.message).toContain("git repository");

    const fresh = projectChoiceView(
      { path: "/work/new", name: "new", exists: false, will_create: true, is_git: false },
      null,
      false,
    );
    expect(fresh.state).toBe("create");
    expect(fresh.actionLabel).toBe("Create project");
    expect(fresh.message).toContain("/work/new");
  });

  test("shows host errors inline and disables submit", () => {
    const view = projectChoiceView(null, "Project folder cannot contain ..", false);
    expect(view.state).toBe("error");
    expect(view.canSubmit).toBe(false);
    expect(view.message).toContain("..");
  });

  test("turns raw transport timeouts into plain helper copy", () => {
    const view = projectChoiceView(
      null,
      "Error: native host timed out (project-pick-folder)",
      false,
    );
    expect(view.state).toBe("error");
    expect(view.message).toBe("Baton Helper is not responding.");
  });
});

describe("project parent path", () => {
  test("returns the containing folder for a root", () => {
    expect(projectParentPath("/Users/billy/Documents/aecon")).toBe(
      "/Users/billy/Documents",
    );
    expect(projectParentPath("/Users/billy/Documents/aecon/")).toBe(
      "/Users/billy/Documents",
    );
    expect(projectParentPath("/")).toBe("/");
  });
});

describe("project helpers", () => {
  test("reads the folder name and builds a compact mark", () => {
    expect(projectFolderName("/Users/billy/Documents/aecon/")).toBe("aecon");
    expect(projectFolderName("C:\\work\\app")).toBe("app");
    expect(projectFolderName("")).toBe("");
    expect(projectInitials("Baton site")).toBe("BS");
    expect(projectInitials("baton")).toBe("B");
    expect(projectInitials("  ")).toBe("W");
  });
});
