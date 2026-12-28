import { describe, expect, test } from "bun:test";
import {
  anchorDelta,
  anchorStaleForScroll,
  firstVisibleAnchor,
} from "../src/workspace/scrollAnchor";

describe("transcript scroll anchor model", () => {
  test("anchors to the first row that reaches the viewport", () => {
    expect(firstVisibleAnchor([], 0)).toBeNull();
    expect(
      firstVisibleAnchor(
        [
          { key: "above", top: -140, bottom: -20 },
          { key: "edge", top: -20, bottom: 80 },
          { key: "below", top: 120, bottom: 240 },
        ],
        420,
      ),
    ).toEqual({ key: "edge", top: -20, scrollTop: 420 });
    expect(
      firstVisibleAnchor(
        [
          { key: "above", top: -140, bottom: 0 },
          { key: "first", top: 24, bottom: 120 },
        ],
        96,
      ),
    ).toEqual({ key: "first", top: 24, scrollTop: 96 });
  });

  test("returns the scroll delta that restores the row to its recorded top", () => {
    expect(anchorDelta({ key: "row", top: 120, scrollTop: 100 }, 420)).toBe(300);
    expect(anchorDelta({ key: "row", top: 120, scrollTop: 100 }, 40)).toBe(-80);
    expect(anchorDelta({ key: "row", top: 120, scrollTop: 100 }, 120)).toBe(0);
  });

  test("treats an anchor as stale once the window scrolls", () => {
    const anchor = { key: "row", top: 120, scrollTop: 100 };
    expect(anchorStaleForScroll(anchor, 100)).toBe(false);
    expect(anchorStaleForScroll(anchor, 100.4)).toBe(false);
    expect(anchorStaleForScroll(anchor, 101)).toBe(true);
    expect(anchorStaleForScroll(anchor, 40)).toBe(true);
  });
});
