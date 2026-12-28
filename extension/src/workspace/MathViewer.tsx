import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import { Cross2Icon, SizeIcon, ZoomInIcon, ZoomOutIcon } from "@radix-ui/react-icons";
import {
  clampDiagramZoom,
  diagramFitScale,
  diagramKeyboardAction,
  diagramPointerMoved,
  diagramScaledSize,
  diagramZoomBounds,
  diagramZoomPercent,
  diagramZoomScroll,
  stepDiagramZoom,
  wheelDiagramZoom,
  type DiagramViewerSize,
} from "./diagramViewerModel";

export type MathViewerProps = {
  content: HTMLElement;
  label?: string | null;
  onClose: () => void;
};

function trapTab(event: ReactKeyboardEvent<HTMLDivElement>, dialog: HTMLDivElement | null) {
  if (!dialog) return;
  const buttons = Array.from(dialog.querySelectorAll<HTMLButtonElement>("button:not([disabled])"));
  if (buttons.length === 0) return;
  const first = buttons[0];
  const last = buttons[buttons.length - 1];
  if (!first || !last) return;
  const active = document.activeElement;
  if (event.shiftKey) {
    if (active === first || active === dialog) {
      event.preventDefault();
      last.focus();
    }
    return;
  }
  if (active === last) {
    event.preventDefault();
    first.focus();
  }
}

/// Full-window viewer for a typeset display equation. It clones the already
/// sanitized KaTeX node (the modal never re-runs KaTeX and adds no HTML), then
/// applies the same fit, zoom, pan, and keyboard math as DiagramViewer.
export function MathViewer({ content, label = null, onClose }: MathViewerProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const mathRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{
    pointerId: number;
    x: number;
    y: number;
    left: number;
    top: number;
  } | null>(null);
  const pendingScrollRef = useRef<{ zoom: number; left: number; top: number } | null>(null);
  const pressRef = useRef<{
    pointerId: number;
    x: number;
    y: number;
    onStage: boolean;
  } | null>(null);
  const [viewport, setViewport] = useState<DiagramViewerSize>({ width: 0, height: 0 });
  const [contentSize, setContentSize] = useState<DiagramViewerSize>({ width: 0, height: 0 });
  const [zoom, setZoom] = useState(1);
  const [dragging, setDragging] = useState(false);
  const title = label?.trim() || "Equation";

  const fitScale = useMemo(() => diagramFitScale(contentSize, viewport), [contentSize, viewport]);
  const bounds = useMemo(() => diagramZoomBounds(fitScale), [fitScale]);
  const scaled = useMemo(
    () => diagramScaledSize(contentSize, fitScale, zoom),
    [contentSize, fitScale, zoom],
  );
  const pannable =
    viewport.width > 0 &&
    (scaled.width > viewport.width || scaled.height > viewport.height);

  useEffect(() => {
    dialogRef.current?.focus({ preventScroll: true });
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  useEffect(() => {
    setZoom((current) => clampDiagramZoom(current, fitScale));
  }, [fitScale]);

  useEffect(() => {
    const guard = (event: KeyboardEvent) => {
      const dialog = dialogRef.current;
      if (!dialog) return;
      const target = event.target as Node | null;
      if (target && typeof target.nodeType === "number" && dialog.contains(target)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
        return;
      }
      event.stopImmediatePropagation();
    };
    window.addEventListener("keydown", guard, true);
    return () => window.removeEventListener("keydown", guard, true);
  }, [onClose]);

  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const measure = () => {
      const width = stage.clientWidth;
      const height = stage.clientHeight;
      setViewport((current) =>
        current.width === width && current.height === height ? current : { width, height },
      );
    };
    measure();
    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(stage);
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, []);

  useLayoutEffect(() => {
    const holder = mathRef.current;
    if (!holder) return;
    const clone = content.cloneNode(true) as HTMLElement;
    clone.classList.add("math-viewer__formula");
    holder.replaceChildren(clone);
    const measure = () => {
      const rect = clone.getBoundingClientRect();
      const width = Math.max(Math.ceil(rect.width), clone.scrollWidth, 1);
      const height = Math.max(Math.ceil(rect.height), clone.scrollHeight, 1);
      setContentSize((current) =>
        current.width === width && current.height === height ? current : { width, height },
      );
    };
    measure();
    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(clone);
    return () => {
      observer?.disconnect();
      holder.replaceChildren();
    };
  }, [content]);

  function applyZoom(next: number, point?: { x: number; y: number }) {
    const stage = stageRef.current;
    const clamped = clampDiagramZoom(next, fitScale);
    if (!stage || clamped === zoom) return;
    const x = point?.x ?? stage.clientWidth / 2;
    const y = point?.y ?? stage.clientHeight / 2;
    const nextScaled = diagramScaledSize(contentSize, fitScale, clamped);
    const offset = diagramZoomScroll(
      { width: stage.clientWidth, height: stage.clientHeight },
      { left: stage.scrollLeft, top: stage.scrollTop },
      { x, y },
      scaled,
      nextScaled,
    );
    pendingScrollRef.current = { zoom: clamped, left: offset.left, top: offset.top };
    setZoom(clamped);
  }

  useLayoutEffect(() => {
    const pending = pendingScrollRef.current;
    const stage = stageRef.current;
    if (!pending || !stage || pending.zoom !== zoom) return;
    pendingScrollRef.current = null;
    stage.scrollLeft = pending.left;
    stage.scrollTop = pending.top;
  }, [zoom]);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? stage.clientHeight : 1;
      const rect = stage.getBoundingClientRect();
      applyZoom(wheelDiagramZoom(zoom, event.deltaY * unit, fitScale), {
        x: event.clientX - rect.left,
        y: event.clientY - rect.top,
      });
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  });

  function onPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return;
    const stage = stageRef.current;
    if (!stage) return;
    pressRef.current = {
      pointerId: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      onStage: event.target === event.currentTarget,
    };
    if (!pannable) return;
    dragRef.current = {
      pointerId: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      left: stage.scrollLeft,
      top: stage.scrollTop,
    };
    try {
      stage.setPointerCapture(event.pointerId);
    } catch {
      // Synthetic pointer events in tests have no capture target.
    }
    setDragging(true);
  }

  function onPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const drag = dragRef.current;
    const stage = stageRef.current;
    if (!drag || !stage || drag.pointerId !== event.pointerId) return;
    stage.scrollLeft = drag.left - (event.clientX - drag.x);
    stage.scrollTop = drag.top - (event.clientY - drag.y);
  }

  function endDrag(event: ReactPointerEvent<HTMLDivElement>) {
    if (dragRef.current?.pointerId !== event.pointerId) return;
    const stage = stageRef.current;
    if (stage?.hasPointerCapture?.(event.pointerId)) {
      stage.releasePointerCapture(event.pointerId);
    }
    dragRef.current = null;
    setDragging(false);
  }

  function onPointerUp(event: ReactPointerEvent<HTMLDivElement>) {
    const press = pressRef.current;
    pressRef.current = null;
    endDrag(event);
    if (!press || press.pointerId !== event.pointerId) return;
    const moved = diagramPointerMoved(event.clientX - press.x, event.clientY - press.y);
    if (press.onStage && !moved) onClose();
  }

  function onPointerCancel(event: ReactPointerEvent<HTMLDivElement>) {
    pressRef.current = null;
    endDrag(event);
  }

  function onKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    event.stopPropagation();
    if (event.key === "Tab") {
      trapTab(event, dialogRef.current);
      return;
    }
    const action = diagramKeyboardAction(event);
    if (action === "close") {
      event.preventDefault();
      onClose();
      return;
    }
    if (action === "zoom-in") {
      event.preventDefault();
      applyZoom(stepDiagramZoom(zoom, 1, fitScale));
      return;
    }
    if (action === "zoom-out") {
      event.preventDefault();
      applyZoom(stepDiagramZoom(zoom, -1, fitScale));
      return;
    }
    if (action === "fit") {
      event.preventDefault();
      applyZoom(1);
      return;
    }
    const stage = stageRef.current;
    if (!stage || event.ctrlKey || event.metaKey || event.altKey) return;
    const step = event.shiftKey ? 160 : 48;
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      stage.scrollLeft -= step;
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      stage.scrollLeft += step;
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      stage.scrollTop -= step;
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      stage.scrollTop += step;
    }
  }

  return createPortal(
    <div
      ref={dialogRef}
      className="diagram-viewer"
      role="dialog"
      aria-modal="true"
      aria-label="Equation viewer"
      data-math-viewer
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      <div className="diagram-viewer__bar">
        <span className="diagram-viewer__title" data-math-title>
          {title}
        </span>
        <div className="diagram-viewer__controls">
          <button
            type="button"
            className="icon-button"
            data-action="math-zoom-out"
            aria-label="Zoom out"
            title="Zoom out"
            aria-disabled={zoom <= bounds.min}
            onClick={() => applyZoom(stepDiagramZoom(zoom, -1, fitScale))}
          >
            <ZoomOutIcon aria-hidden width={14} height={14} />
          </button>
          <span className="diagram-viewer__zoom" data-math-zoom aria-live="polite">
            {diagramZoomPercent(zoom)}
          </span>
          <button
            type="button"
            className="icon-button"
            data-action="math-zoom-in"
            aria-label="Zoom in"
            title="Zoom in"
            aria-disabled={zoom >= bounds.max}
            onClick={() => applyZoom(stepDiagramZoom(zoom, 1, fitScale))}
          >
            <ZoomInIcon aria-hidden width={14} height={14} />
          </button>
          <button
            type="button"
            className="icon-button"
            data-action="math-fit"
            aria-label="Fit to screen"
            title="Fit to screen"
            aria-disabled={zoom === 1}
            onClick={() => applyZoom(1)}
          >
            <SizeIcon aria-hidden width={14} height={14} />
          </button>
          <span className="diagram-viewer__separator" aria-hidden />
          <button
            type="button"
            className="icon-button"
            data-action="math-close"
            aria-label="Close equation viewer"
            title="Close equation viewer"
            onClick={onClose}
          >
            <Cross2Icon aria-hidden width={14} height={14} />
          </button>
        </div>
      </div>
      <div
        ref={stageRef}
        className="diagram-viewer__stage"
        data-math-stage
        data-math-pannable={pannable ? "true" : "false"}
        data-math-dragging={dragging ? "true" : "false"}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerCancel}
        onLostPointerCapture={endDrag}
      >
        <div
          className="diagram-viewer__frame"
          data-math-frame
          style={{ width: scaled.width, height: scaled.height }}
        >
          <div
            ref={mathRef}
            className="diagram-viewer__diagram math-viewer__content"
            data-math-content
          />
        </div>
      </div>
    </div>,
    document.body,
  );
}
