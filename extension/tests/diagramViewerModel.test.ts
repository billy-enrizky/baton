import { describe, expect, test } from "bun:test";
import {
  DIAGRAM_VIEWER_DRAG_SLOP,
  DIAGRAM_VIEWER_FALLBACK_SIZE,
  DIAGRAM_VIEWER_MAX_ZOOM,
  DIAGRAM_VIEWER_MIN_ZOOM,
  DIAGRAM_VIEWER_ZOOM_STEP,
  clampDiagramZoom,
  diagramContentSize,
  diagramFitScale,
  diagramFrameOrigin,
  diagramKeyboardAction,
  diagramPointerMoved,
  diagramScaledSize,
  diagramZoomBounds,
  diagramZoomPercent,
  diagramZoomScroll,
  parseDiagramViewBox,
  stepDiagramZoom,
  wheelDiagramZoom,
} from "../src/workspace/diagramViewerModel";

function attributes(values: Record<string, string | null>) {
  return {
    getAttribute(name: string) {
      return values[name] ?? null;
    },
  };
}

describe("diagram viewer model", () => {
  test("reads the content size from the viewBox, then width and height, then the fallback", () => {
    expect(parseDiagramViewBox("0 0 320 180")).toEqual({ width: 320, height: 180 });
    expect(parseDiagramViewBox("  0, 0, 100, 050 ")).toEqual({ width: 100, height: 50 });
    expect(parseDiagramViewBox("0 0 0 10")).toBeNull();
    expect(parseDiagramViewBox("0 0 10")).toBeNull();
    expect(parseDiagramViewBox("0 0 10 nope")).toBeNull();
    expect(parseDiagramViewBox(null)).toBeNull();

    expect(diagramContentSize(attributes({ viewBox: "0 0 400 200", width: "10", height: "10" }))).toEqual(
      { width: 400, height: 200 },
    );
    expect(diagramContentSize(attributes({ width: "300px", height: "150" }))).toEqual({
      width: 300,
      height: 150,
    });
    expect(
      diagramContentSize(attributes({}), { width: 500, height: 250 }),
    ).toEqual({ width: 500, height: 250 });
    expect(diagramContentSize(attributes({}))).toEqual(DIAGRAM_VIEWER_FALLBACK_SIZE);
  });

  test("fits the diagram inside the stage with padding and never upscales", () => {
    const content = { width: 1000, height: 500 };
    // 1024x768 stage minus 24 px padding on each side leaves 976x720.
    expect(diagramFitScale(content, { width: 1024, height: 768 })).toBeCloseTo(0.976, 5);
    const tall = { width: 200, height: 1000 };
    expect(diagramFitScale(tall, { width: 1024, height: 768 })).toBeCloseTo(0.72, 5);
    expect(diagramFitScale({ width: 10, height: 10 }, { width: 1024, height: 768 })).toBe(1);
    expect(diagramFitScale(content, { width: 0, height: 0 })).toBe(1);
    // Short stages shrink the padding instead of going negative.
    expect(diagramFitScale(content, { width: 100, height: 40 }, 24)).toBeCloseTo(0.04, 5);
  });

  test("bounds zoom relative to the fit and reaches natural size for huge diagrams", () => {
    expect(diagramZoomBounds(1)).toEqual({ min: DIAGRAM_VIEWER_MIN_ZOOM, max: DIAGRAM_VIEWER_MAX_ZOOM });
    const huge = diagramZoomBounds(0.05);
    expect(huge.max).toBe(20);
    expect(huge.min).toBe(DIAGRAM_VIEWER_MIN_ZOOM);
    expect(clampDiagramZoom(0.01, 1)).toBe(DIAGRAM_VIEWER_MIN_ZOOM);
    expect(clampDiagramZoom(100, 1)).toBe(DIAGRAM_VIEWER_MAX_ZOOM);
    expect(clampDiagramZoom(Number.NaN, 1)).toBe(1);
    expect(clampDiagramZoom(15, 0.05)).toBe(15);
  });

  test("steps zoom by the step factor and clamps", () => {
    expect(stepDiagramZoom(1, 1, 1)).toBe(DIAGRAM_VIEWER_ZOOM_STEP);
    expect(stepDiagramZoom(1, -1, 1)).toBeCloseTo(1 / DIAGRAM_VIEWER_ZOOM_STEP, 10);
    expect(stepDiagramZoom(DIAGRAM_VIEWER_MAX_ZOOM, 1, 1)).toBe(DIAGRAM_VIEWER_MAX_ZOOM);
    expect(stepDiagramZoom(DIAGRAM_VIEWER_MIN_ZOOM, -1, 1)).toBe(DIAGRAM_VIEWER_MIN_ZOOM);
  });

  test("wheel zoom follows the delta direction and caps the delta", () => {
    expect(wheelDiagramZoom(1, -100, 1)).toBeGreaterThan(1);
    expect(wheelDiagramZoom(1, 100, 1)).toBeLessThan(1);
    expect(wheelDiagramZoom(1, -10000, 1)).toBe(wheelDiagramZoom(1, -100, 1));
    expect(wheelDiagramZoom(1, 0, 1)).toBe(1);
    expect(wheelDiagramZoom(1, -100, 1)).toBeCloseTo(Math.exp(100 / 150), 10);
  });

  test("reports the zoom percent and scaled size", () => {
    expect(diagramZoomPercent(1)).toBe("100%");
    expect(diagramZoomPercent(1.25)).toBe("125%");
    expect(diagramZoomPercent(0.333)).toBe("33%");
    expect(diagramScaledSize({ width: 400, height: 200 }, 0.5, 1)).toEqual({
      width: 200,
      height: 100,
    });
    expect(diagramScaledSize({ width: 400, height: 200 }, 0.5, 2)).toEqual({
      width: 400,
      height: 200,
    });
    expect(diagramScaledSize({ width: 1, height: 1 }, 0.01, 0.25)).toEqual({ width: 1, height: 1 });
  });

  test("maps viewer keys and leaves modified shortcuts alone", () => {
    const key = (k: string, extra: Partial<{ ctrlKey: boolean; metaKey: boolean; altKey: boolean }> = {}) => ({
      key: k,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      ...extra,
    });
    expect(diagramKeyboardAction(key("Escape"))).toBe("close");
    expect(diagramKeyboardAction(key("Escape", { metaKey: true }))).toBe("close");
    expect(diagramKeyboardAction(key("+"))).toBe("zoom-in");
    expect(diagramKeyboardAction(key("="))).toBe("zoom-in");
    expect(diagramKeyboardAction(key("-"))).toBe("zoom-out");
    expect(diagramKeyboardAction(key("_"))).toBe("zoom-out");
    expect(diagramKeyboardAction(key("0"))).toBe("fit");
    expect(diagramKeyboardAction(key("+", { ctrlKey: true }))).toBeNull();
    expect(diagramKeyboardAction(key("0", { altKey: true }))).toBeNull();
    expect(diagramKeyboardAction(key("a"))).toBeNull();
  });

  test("centers the frame and keeps the pointer's diagram point fixed across zoom", () => {
    const stage = { width: 1000, height: 1000 };
    expect(diagramFrameOrigin(stage, { width: 800, height: 400 })).toEqual({ x: 100, y: 300 });
    expect(diagramFrameOrigin(stage, { width: 1200, height: 400 })).toEqual({ x: 0, y: 300 });

    // A centered 800 px frame grows to 1558 px around the stage center.
    expect(
      diagramZoomScroll(
        stage,
        { left: 0, top: 0 },
        { x: 500, y: 500 },
        { width: 800, height: 800 },
        { width: 1558, height: 1558 },
      ),
    ).toEqual({ left: 279, top: 279 });

    // Zooming out of an overflowing frame keeps the point under the pointer.
    expect(
      diagramZoomScroll(
        stage,
        { left: 800, top: 0 },
        { x: 500, y: 500 },
        { width: 2000, height: 1000 },
        { width: 1600, height: 800 },
      ),
    ).toEqual({ left: 540, top: 0 });

    // A frame that still fits stays unscrolled and centered.
    expect(
      diagramZoomScroll(
        stage,
        { left: 0, top: 0 },
        { x: 500, y: 500 },
        { width: 400, height: 400 },
        { width: 500, height: 500 },
      ),
    ).toEqual({ left: 0, top: 0 });
  });

  test("treats a press within the drag slop as a click, not a pan", () => {
    expect(DIAGRAM_VIEWER_DRAG_SLOP).toBe(4);
    expect(diagramPointerMoved(0, 0)).toBe(false);
    expect(diagramPointerMoved(3, 0)).toBe(false);
    expect(diagramPointerMoved(4, 0)).toBe(false);
    expect(diagramPointerMoved(0, 5)).toBe(true);
    expect(diagramPointerMoved(3, 3)).toBe(true);
  });
});
