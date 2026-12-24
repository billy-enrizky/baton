import { describe, expect, test } from "bun:test";
import { filterProjects } from "../src/workspace/projects";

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
