/// Full-window Mermaid diagram viewer math: the fit-to-stage scale, a zoom
/// bound relative to that fit, and the keyboard and wheel mappings. Everything
/// here is pure so the viewer's behavior is testable without a DOM.

export const DIAGRAM_VIEWER_MIN_ZOOM = 0.25;
export const DIAGRAM_VIEWER_MAX_ZOOM = 8;
export const DIAGRAM_VIEWER_ZOOM_STEP = 1.25;
export const DIAGRAM_VIEWER_FIT_PADDING = 24;
export const DIAGRAM_VIEWER_WHEEL_DELTA_CAP = 100;
export const DIAGRAM_VIEWER_WHEEL_SENSITIVITY = 150;
export const DIAGRAM_VIEWER_FALLBACK_SIZE = { width: 640, height: 360 } as const;
export const DIAGRAM_VIEWER_DRAG_SLOP = 4;

export type DiagramViewerSize = { width: number; height: number };

export type DiagramViewerAttributes = {
  getAttribute(name: string): string | null;
};

export type DiagramViewerKeyboardAction = "close" | "zoom-in" | "zoom-out" | "fit";

export function parseDiagramViewBox(viewBox: string | null): DiagramViewerSize | null {
  const parts = (viewBox ?? "")
    .trim()
    .split(/[\s,]+/)
    .map(Number);
  if (parts.length !== 4 || parts.some((part) => !Number.isFinite(part))) return null;
  const width = parts[2];
  const height = parts[3];
  if (width === undefined || height === undefined || !(width > 0) || !(height > 0)) return null;
  return { width, height };
}

export function diagramContentSize(
  attributes: DiagramViewerAttributes,
  fallback?: Partial<DiagramViewerSize> | null,
): DiagramViewerSize {
  const fromViewBox = parseDiagramViewBox(attributes.getAttribute("viewBox"));
  if (fromViewBox) return fromViewBox;
  const width = Number.parseFloat(attributes.getAttribute("width") ?? "");
  const height = Number.parseFloat(attributes.getAttribute("height") ?? "");
  if (Number.isFinite(width) && width > 0 && Number.isFinite(height) && height > 0) {
    return { width, height };
  }
  if (
    fallback &&
    (fallback.width ?? 0) > 0 &&
    (fallback.height ?? 0) > 0
  ) {
    return { width: fallback.width!, height: fallback.height! };
  }
  return { ...DIAGRAM_VIEWER_FALLBACK_SIZE };
}

export function diagramFitScale(
  content: DiagramViewerSize,
  viewport: DiagramViewerSize,
  padding = DIAGRAM_VIEWER_FIT_PADDING,
): number {
  if (
    !(content.width > 0) ||
    !(content.height > 0) ||
    !(viewport.width > 0) ||
    !(viewport.height > 0)
  ) {
    return 1;
  }
  const padX = Math.min(padding, viewport.width / 4);
  const padY = Math.min(padding, viewport.height / 4);
  const availableWidth = Math.max(1, viewport.width - padX * 2);
  const availableHeight = Math.max(1, viewport.height - padY * 2);
  const fill = Math.min(availableWidth / content.width, availableHeight / content.height);
  return Math.min(1, fill);
}

export function diagramZoomBounds(fitScale: number): { min: number; max: number } {
  const fit = fitScale > 0 ? fitScale : 1;
  return {
    min: Math.min(DIAGRAM_VIEWER_MIN_ZOOM, 1 / fit),
    max: Math.max(DIAGRAM_VIEWER_MAX_ZOOM, 1 / fit),
  };
}

export function clampDiagramZoom(zoom: number, fitScale: number): number {
  if (!Number.isFinite(zoom)) return 1;
  const { min, max } = diagramZoomBounds(fitScale);
  return Math.min(max, Math.max(min, zoom));
}

export function stepDiagramZoom(zoom: number, direction: 1 | -1, fitScale: number): number {
  const factor = direction > 0 ? DIAGRAM_VIEWER_ZOOM_STEP : 1 / DIAGRAM_VIEWER_ZOOM_STEP;
  return clampDiagramZoom(zoom * factor, fitScale);
}

export function wheelDiagramZoom(zoom: number, deltaY: number, fitScale: number): number {
  if (!Number.isFinite(deltaY) || deltaY === 0) return clampDiagramZoom(zoom, fitScale);
  const bounded = Math.max(
    -DIAGRAM_VIEWER_WHEEL_DELTA_CAP,
    Math.min(DIAGRAM_VIEWER_WHEEL_DELTA_CAP, deltaY),
  );
  return clampDiagramZoom(zoom * Math.exp(-bounded / DIAGRAM_VIEWER_WHEEL_SENSITIVITY), fitScale);
}

export function diagramZoomPercent(zoom: number): string {
  return `${Math.round(zoom * 100)}%`;
}

export function diagramScaledSize(
  content: DiagramViewerSize,
  fitScale: number,
  zoom: number,
): DiagramViewerSize {
  const scale = (fitScale > 0 ? fitScale : 1) * zoom;
  return {
    width: Math.max(1, Math.round(content.width * scale)),
    height: Math.max(1, Math.round(content.height * scale)),
  };
}

export function diagramKeyboardAction(event: {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
}): DiagramViewerKeyboardAction | null {
  if (event.key === "Escape") return "close";
  if (event.ctrlKey || event.metaKey || event.altKey) return null;
  if (event.key === "+" || event.key === "=") return "zoom-in";
  if (event.key === "-" || event.key === "_") return "zoom-out";
  if (event.key === "0") return "fit";
  return null;
}

/// The frame is centered with `margin: auto`, so its origin sits at half the
/// leftover space on each axis and collapses to zero once it outgrows the stage.
export function diagramFrameOrigin(
  stage: DiagramViewerSize,
  frame: DiagramViewerSize,
): { x: number; y: number } {
  return {
    x: Math.max(0, (stage.width - frame.width) / 2),
    y: Math.max(0, (stage.height - frame.height) / 2),
  };
}

/// Scroll offsets that keep the diagram point under `point` fixed across a zoom
/// change, accounting for the centered frame moving as its size changes.
export function diagramZoomScroll(
  stage: DiagramViewerSize,
  scroll: { left: number; top: number },
  point: { x: number; y: number },
  previous: DiagramViewerSize,
  next: DiagramViewerSize,
): { left: number; top: number } {
  const oldOrigin = diagramFrameOrigin(stage, previous);
  const newOrigin = diagramFrameOrigin(stage, next);
  const fractionX =
    previous.width > 0 ? (scroll.left + point.x - oldOrigin.x) / previous.width : 0;
  const fractionY =
    previous.height > 0 ? (scroll.top + point.y - oldOrigin.y) / previous.height : 0;
  return {
    left: Math.max(0, fractionX * next.width + newOrigin.x - point.x),
    top: Math.max(0, fractionY * next.height + newOrigin.y - point.y),
  };
}

export function diagramPointerMoved(dx: number, dy: number): boolean {
  return Math.hypot(dx, dy) > DIAGRAM_VIEWER_DRAG_SLOP;
}
