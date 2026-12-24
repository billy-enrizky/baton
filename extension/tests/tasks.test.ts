import { describe, expect, test } from "bun:test";
import {
  filterTaskIssues,
  taskCounts,
  taskKey,
  taskStartLabel,
  type TaskReport,
} from "../src/workspace/tasks";

const report: TaskReport = {
  cwd: "/repo",
  repo: "example/repo",
  issues: [
    { number: 12, title: "Fix the parser", url: "https://example/12", state: "OPEN", labels: ["bug"] },
    { number: 7, title: "Add the task page", url: "https://example/7", state: "OPEN", labels: [] },
  ],
  linear: [
    { identifier: "ENG-3", title: "Ship the importer", url: "", state_name: "Todo", state_type: "unstarted" },
  ],
  github_error: null,
  linear_error: null,
};

describe("task page helpers", () => {
  test("filters issues by a case-insensitive title match", () => {
    expect(filterTaskIssues(report.issues, "").length).toBe(2);
    expect(filterTaskIssues(report.issues, "PARSER").map((issue) => issue.number)).toEqual([12]);
    expect(filterTaskIssues(report.issues, "  ").length).toBe(2);
    expect(filterTaskIssues(report.linear, "importer").map((issue) => issue.identifier)).toEqual(["ENG-3"]);
    expect(filterTaskIssues(report.issues, "nothing").length).toBe(0);
  });

  test("counts both sources and handles a missing report", () => {
    expect(taskCounts(report)).toEqual({ github: 2, linear: 1 });
    expect(taskCounts(null)).toEqual({ github: 0, linear: 0 });
  });

  test("names a start key and label per source", () => {
    expect(taskKey({ number: 12 })).toBe("github:12");
    expect(taskKey({ linear: "ENG-3" })).toBe("linear:ENG-3");
    expect(taskStartLabel({ number: 12 })).toBe("#12");
    expect(taskStartLabel({ linear: "ENG-3" })).toBe("ENG-3");
  });
});
