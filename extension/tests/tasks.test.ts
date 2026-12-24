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
  gitlab: [
    { number: 21, title: "Fix the uploader", url: "https://gitlab.example/21", state: "opened", labels: ["backend"] },
  ],
  linear: [
    { identifier: "ENG-3", title: "Ship the importer", url: "", state_name: "Todo", state_type: "unstarted" },
  ],
  github_error: null,
  gitlab_error: null,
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

  test("counts every source and handles a missing report", () => {
    expect(taskCounts(report)).toEqual({ github: 2, gitlab: 1, linear: 1 });
    expect(taskCounts(null)).toEqual({ github: 0, gitlab: 0, linear: 0 });
    expect(filterTaskIssues(report.gitlab, "uploader").map((issue) => issue.number)).toEqual([21]);
  });

  test("names a start key and label per source", () => {
    expect(taskKey({ number: 12 })).toBe("github:12");
    expect(taskKey({ gitlab: 21 })).toBe("gitlab:21");
    expect(taskKey({ linear: "ENG-3" })).toBe("linear:ENG-3");
    expect(taskStartLabel({ number: 12 })).toBe("#12");
    expect(taskStartLabel({ gitlab: 21 })).toBe("#21");
    expect(taskStartLabel({ linear: "ENG-3" })).toBe("ENG-3");
  });
});
