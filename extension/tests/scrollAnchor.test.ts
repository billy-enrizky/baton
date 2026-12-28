import { describe, expect, test } from "bun:test";
import { anchorDelta, firstVisibleAnchor } from "../src/workspace/scrollAnchor";

describe("transcript scroll anchor model", () => {
  test("anchors to the first row that reaches the viewport", () => {
    expect(firstVisibleAnchor([])).toBeNull();
    expect(
      firstVisibleAnchor([
        { key: "above", top: -140, bottom: -20 },
        { key: "edge", top: -20, bottom: 80 },
        { key: "below", top: 120, bottom: 240 },
      ]),
    ).toEqual({ key: "edge", top: -20 });
    expect(
      firstVisibleAnchor([
        { key: "above", top: -140, bottom: 0 },
        { key: "first", top: 24, bottom: 120 },
      ]),
    ).toEqual({ key: "first", top: 24 });
  });

  test("returns the scroll delta that restores the row to its recorded top", () => {
    expect(anchorDelta({ key: "row", top: 120 }, 420)).toBe(300);
    expect(anchorDelta({ key: "row", top: 120 }, 40)).toBe(-80);
    expect(anchorDelta({ key: "row", top: 120 }, 120)).toBe(0);
  });
});
