import { describe, expect, test } from "bun:test";
import { parseRailHidden, RAIL_DESTINATIONS, toggleRailHidden } from "../src/workspace/rail";

describe("rail preferences", () => {
  test("parses stored hidden ids in canonical order and drops unknown values", () => {
    expect(parseRailHidden(undefined)).toEqual([]);
    expect(parseRailHidden("files")).toEqual([]);
    expect(parseRailHidden(["files", 7, "nope", "tasks"])).toEqual(["files", "tasks"]);
    expect(RAIL_DESTINATIONS.map((item) => item.id)).toContain("openbrowser");
  });

  test("toggles a destination and keeps the rail order", () => {
    const once = toggleRailHidden([], "files");
    expect(once).toEqual(["files"]);
    const twice = toggleRailHidden(once, "files");
    expect(twice).toEqual([]);
    const combined = toggleRailHidden(["usage"], "activity");
    expect(combined).toEqual(["activity", "usage"]);
    expect(toggleRailHidden(["files"], "unknown")).toEqual(["files"]);
  });
});
