import { describe, expect, test } from "bun:test";
import {
  defaultRailHidden,
  isOptionalRailId,
  parseRailHidden,
  RAIL_DESTINATIONS,
  toggleRailHidden,
} from "../src/workspace/rail";

const optional = RAIL_DESTINATIONS.filter((item) => item.optional).map((item) => item.id);

describe("rail preferences", () => {
  test("a first run shows only Threads and Settings, with projects inside Threads", () => {
    expect(RAIL_DESTINATIONS.filter((item) => !item.optional).map((item) => item.id)).toEqual([
      "threads",
    ]);
    expect(defaultRailHidden()).toEqual([...optional]);
    expect(parseRailHidden(undefined)).toEqual([...optional]);
    expect(parseRailHidden("files")).toEqual([...optional]);
    expect(optional).toContain("openbrowser");
    expect(optional).not.toContain("projects");
    expect(isOptionalRailId("threads")).toBe(false);
    expect(isOptionalRailId("projects")).toBe(false);
    expect(isOptionalRailId("files")).toBe(true);
  });

  test("parses stored hidden ids in canonical order and drops unknown values", () => {
    expect(parseRailHidden(["files", 7, "nope", "tasks"])).toEqual(["files", "tasks"]);
    expect(parseRailHidden(["threads", "projects", "usage"])).toEqual(["usage"]);
    expect(parseRailHidden([])).toEqual([]);
  });

  test("toggles an optional destination and keeps the rail order", () => {
    const added = toggleRailHidden(defaultRailHidden(), "files");
    expect(added).not.toContain("files");
    expect(added).toHaveLength(optional.length - 1);
    const removed = toggleRailHidden(added, "files");
    expect(removed).toContain("files");
    expect(toggleRailHidden([], "files")).toEqual(["files"]);
    expect(toggleRailHidden(["files"], "unknown")).toEqual(["files"]);
    expect(toggleRailHidden([], "threads")).toEqual([]);
  });
});
