import { describe, expect, test } from "bun:test";
import {
  hideProject,
  parseHiddenProjects,
  projectDisplayLabels,
  showProject,
  sortHiddenProjects,
} from "../src/workspace/hiddenProjects";

describe("hidden projects", () => {
  test("parses stored rows, drops malformed entries, and dedupes cwds", () => {
    expect(parseHiddenProjects(undefined)).toEqual([]);
    expect(parseHiddenProjects("nope")).toEqual([]);
    expect(
      parseHiddenProjects([
        { cwd: "/work/site", hiddenAt: 10 },
        { cwd: "/work/site", hiddenAt: 20 },
        { cwd: " ", hiddenAt: 30 },
        { cwd: 7 },
        null,
        { cwd: "/work/api" },
      ]),
    ).toEqual([
      { cwd: "/work/site", hiddenAt: 10 },
      { cwd: "/work/api", hiddenAt: 0 },
    ]);
  });

  test("hide moves the project to the top, show removes it", () => {
    const first = hideProject([], "/work/site", 100);
    expect(first).toEqual([{ cwd: "/work/site", hiddenAt: 100 }]);
    const second = hideProject(first, "/work/api", 200);
    expect(second).toEqual([
      { cwd: "/work/api", hiddenAt: 200 },
      { cwd: "/work/site", hiddenAt: 100 },
    ]);
    const refreshed = hideProject(second, "/work/site", 300);
    expect(refreshed).toEqual([
      { cwd: "/work/site", hiddenAt: 300 },
      { cwd: "/work/api", hiddenAt: 200 },
    ]);
    expect(showProject(refreshed, "/work/site")).toEqual([
      { cwd: "/work/api", hiddenAt: 200 },
    ]);
    expect(hideProject(refreshed, "")).toBe(refreshed);
  });

  test("sorts by most recent hide, then display label", () => {
    const hidden = [
      { cwd: "/b", hiddenAt: 1 },
      { cwd: "/a", hiddenAt: 1 },
      { cwd: "/c", hiddenAt: 2 },
    ];
    expect(sortHiddenProjects(hidden, (cwd) => cwd.slice(1)).map((entry) => entry.cwd)).toEqual([
      "/c",
      "/a",
      "/b",
    ]);
  });

  test("same-named projects carry their parent folder in labels", () => {
    const labels = projectDisplayLabels([
      { cwd: "/work/client/app", label: "app" },
      { cwd: "/work/server/app", label: "app" },
      { cwd: "/work/unique", label: "unique" },
    ]);
    expect(labels.get("/work/client/app")).toBe("client/app");
    expect(labels.get("/work/server/app")).toBe("server/app");
    expect(labels.get("/work/unique")).toBe("unique");
  });
});
