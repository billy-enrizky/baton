import { describe, expect, test } from "bun:test";
import { groupThreadsByProject } from "../src/workspace/sidebarGroups";

type Thread = {
  id: string;
  cwd: string;
  project_root?: string | null;
  running_turns: number;
};

const labelFor = (cwd: string) => cwd.split("/").pop() ?? cwd;

describe("sidebar project groups", () => {
  test("groups threads under their project in first-seen order", () => {
    const threads: Thread[] = [
      { id: "a", cwd: "/work/alpha", running_turns: 0 },
      { id: "b", cwd: "/work/beta", running_turns: 0 },
      { id: "c", cwd: "/work/alpha", running_turns: 0 },
      { id: "d", cwd: "/work/beta", running_turns: 0 },
    ];
    const groups = groupThreadsByProject(threads, labelFor);
    expect(groups.map((group) => group.cwd)).toEqual(["/work/alpha", "/work/beta"]);
    expect(groups.map((group) => group.label)).toEqual(["alpha", "beta"]);
    expect(groups[0]!.threads.map((thread) => thread.id)).toEqual(["a", "c"]);
    expect(groups[1]!.threads.map((thread) => thread.id)).toEqual(["b", "d"]);
  });

  test("working threads rise to the top of their project", () => {
    const threads: Thread[] = [
      { id: "a", cwd: "/work/alpha", running_turns: 0 },
      { id: "b", cwd: "/work/beta", running_turns: 1 },
      { id: "c", cwd: "/work/alpha", running_turns: 2 },
      { id: "d", cwd: "/work/alpha", running_turns: 0 },
    ];
    const groups = groupThreadsByProject(threads, labelFor);
    expect(groups.map((group) => group.cwd)).toEqual(["/work/alpha", "/work/beta"]);
    expect(groups[0]!.threads.map((thread) => thread.id)).toEqual(["c", "a", "d"]);
    expect(groups[1]!.threads.map((thread) => thread.id)).toEqual(["b"]);
  });

  test("a linked worktree thread stays under its project group", () => {
    const threads: Thread[] = [
      { id: "main", cwd: "/work/alpha", project_root: "/work/alpha", running_turns: 0 },
      {
        id: "worktree",
        cwd: "/home/.baton/worktrees/1234/feature-x",
        project_root: "/work/alpha",
        running_turns: 0,
      },
    ];
    const groups = groupThreadsByProject(threads, labelFor);
    expect(groups.map((group) => group.cwd)).toEqual(["/work/alpha"]);
    expect(groups[0]!.threads.map((thread) => thread.id)).toEqual(["main", "worktree"]);
  });

  test("an empty list has no groups", () => {
    expect(groupThreadsByProject([], labelFor)).toEqual([]);
  });
});
