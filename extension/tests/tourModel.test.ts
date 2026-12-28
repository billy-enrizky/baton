import { describe, expect, test } from "bun:test";
import {
  TOUR_DONE_KEY,
  TOUR_STEPS,
  tourBubblePosition,
  tourProgressLabel,
  tourSpotRect,
  tourStep,
} from "../src/workspace/tourModel";

describe("first-run tour model", () => {
  test("bounds step indexes and names every step", () => {
    expect(tourStep(-1)).toBeNull();
    expect(tourStep(TOUR_STEPS.length)).toBeNull();
    expect(tourStep(0.5)).toBeNull();
    expect(tourStep(Number.NaN)).toBeNull();
    expect(tourStep(0)?.id).toBe("composer");
    expect(tourStep(TOUR_STEPS.length - 1)?.id).toBe("palette");
    expect(new Set(TOUR_STEPS.map((step) => step.id)).size).toBe(TOUR_STEPS.length);
    for (const step of TOUR_STEPS) {
      expect(step.title.trim().length).toBeGreaterThan(0);
      expect(step.body.trim().length).toBeGreaterThan(0);
      if (step.target !== null) {
        expect(step.target.startsWith("[")).toBe(true);
        expect(step.target.endsWith("]")).toBe(true);
      }
    }
    expect(TOUR_STEPS.filter((step) => step.target === null)).toHaveLength(1);
    expect(TOUR_DONE_KEY).toBe("tourDone");
  });

  test("pads the highlighted target and clips it to the viewport", () => {
    const viewport = { width: 1024, height: 768 };
    expect(tourSpotRect(null, viewport)).toBeNull();
    expect(tourSpotRect({ top: 10, left: 10, width: 0, height: 0 }, viewport)).toBeNull();
    expect(tourSpotRect({ top: 2, left: 2, width: 100, height: 40 }, viewport, 6)).toEqual({
      top: 0,
      left: 0,
      width: 108,
      height: 48,
    });
    expect(tourSpotRect({ top: 700, left: 950, width: 100, height: 80 }, viewport, 6)).toEqual({
      top: 694,
      left: 944,
      width: 80,
      height: 74,
    });
    expect(tourSpotRect({ top: 20, left: 1200, width: 100, height: 40 }, viewport)).toBeNull();
  });

  test("places the bubble below or above the target and clamps it inside the viewport", () => {
    const viewport = { width: 1024, height: 768 };
    const bubble = { width: 336, height: 168 };
    expect(tourBubblePosition(null, viewport, bubble)).toEqual({
      left: 344,
      top: 300,
      placement: "center",
    });
    expect(
      tourBubblePosition({ top: 100, left: 400, width: 200, height: 40 }, viewport, bubble),
    ).toEqual({ left: 332, top: 154, placement: "bottom" });
    expect(
      tourBubblePosition({ top: 650, left: 10, width: 200, height: 40 }, viewport, bubble),
    ).toEqual({ left: 16, top: 468, placement: "top" });
    expect(
      tourBubblePosition({ top: 100, left: 950, width: 60, height: 40 }, viewport, bubble),
    ).toEqual({ left: 672, top: 154, placement: "bottom" });
    expect(
      tourBubblePosition(
        { top: 20, left: 20, width: 980, height: 700 },
        { width: 400, height: 300 },
        bubble,
      ),
    ).toEqual({ left: 48, top: 116, placement: "bottom" });
  });

  test("labels progress without zero padding", () => {
    expect(tourProgressLabel(0)).toBe("1 of 5");
    expect(tourProgressLabel(TOUR_STEPS.length - 1)).toBe("5 of 5");
  });
});
