import { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  TOUR_STEPS,
  tourBubblePosition,
  tourProgressLabel,
  tourSpotRect,
  tourStep,
  type TourBubble,
  type TourRect,
} from "./tourModel";

export type TourProps = {
  step: number;
  onStep: (index: number) => void;
  onDone: () => void;
};

const FOCUSABLE =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/// First-run tour overlay: a spotlight around one real control and a short
/// bubble that names it. Escape or Skip closes; the arrow keys move between
/// steps, Enter presses the focused button, and Tab stays inside the bubble.
export function Tour({ step, onStep, onDone }: TourProps) {
  const definition = tourStep(step);
  const bubbleRef = useRef<HTMLDivElement>(null);
  const [spot, setSpot] = useState<TourRect | null>(null);
  const [position, setPosition] = useState<TourBubble>({
    left: 0,
    top: 0,
    placement: "center",
  });

  useLayoutEffect(() => {
    if (!definition) return;
    let cancelled = false;
    const measure = () => {
      if (cancelled) return;
      const viewport = { width: window.innerWidth, height: window.innerHeight };
      const element = definition.target ? document.querySelector(definition.target) : null;
      const nextSpot = tourSpotRect(element ? element.getBoundingClientRect() : null, viewport);
      const bubble = bubbleRef.current?.getBoundingClientRect();
      setSpot(nextSpot);
      setPosition(
        tourBubblePosition(nextSpot, viewport, {
          width: bubble?.width || 336,
          height: bubble?.height || 168,
        }),
      );
    };
    const element = definition.target ? document.querySelector(definition.target) : null;
    element?.scrollIntoView?.({ block: "center", inline: "nearest" });
    measure();
    window.addEventListener("resize", measure);
    window.addEventListener("scroll", measure, true);
    return () => {
      cancelled = true;
      window.removeEventListener("resize", measure);
      window.removeEventListener("scroll", measure, true);
    };
  }, [definition]);

  useEffect(() => {
    if (!definition) return;
    bubbleRef.current?.focus();
  }, [definition]);

  useEffect(() => {
    if (!definition) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onDone();
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        if (step + 1 < TOUR_STEPS.length) onStep(step + 1);
        else onDone();
        return;
      }
      if (event.key === "ArrowLeft" && step > 0) {
        event.preventDefault();
        onStep(step - 1);
        return;
      }
      if (event.key === "Tab") {
        const items = Array.from(
          bubbleRef.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [],
        );
        if (items.length === 0) {
          event.preventDefault();
          return;
        }
        const first = items[0]!;
        const last = items[items.length - 1]!;
        const active = document.activeElement as HTMLElement | null;
        const inside = active ? items.includes(active) : false;
        if (event.shiftKey) {
          if (!inside || active === first) {
            event.preventDefault();
            last.focus();
          }
        } else if (!inside || active === last) {
          event.preventDefault();
          first.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [definition, onDone, onStep, step]);

  if (!definition) return null;
  const last = step + 1 >= TOUR_STEPS.length;

  return (
    <div className="tour" data-tour data-tour-step={definition.id}>
      <div
        className="tour__scrim"
        data-tour-scrim
        data-dim={spot ? "false" : "true"}
        aria-hidden="true"
      />
      {spot ? (
        <div
          className="tour__spot"
          data-tour-spot
          aria-hidden="true"
          style={{
            top: spot.top,
            left: spot.left,
            width: spot.width,
            height: spot.height,
          }}
        />
      ) : null}
      <div
        ref={bubbleRef}
        className="tour__bubble"
        data-tour-bubble
        data-placement={position.placement}
        role="dialog"
        aria-modal="true"
        aria-labelledby="tour-title"
        aria-describedby="tour-body"
        tabIndex={-1}
        style={{ top: position.top, left: position.left }}
      >
        <h2 id="tour-title" className="tour__title">
          {definition.title}
        </h2>
        <p id="tour-body" className="tour__body">
          {definition.body}
        </p>
        <div className="tour__actions">
          <span className="tour__progress">{tourProgressLabel(step)}</span>
          <button
            type="button"
            className="tour__skip"
            data-action="tour-skip"
            onClick={onDone}
          >
            Skip
          </button>
          <span className="tour__nav">
            {step > 0 ? (
              <button
                type="button"
                className="tour__back"
                data-action="tour-back"
                onClick={() => onStep(step - 1)}
              >
                Back
              </button>
            ) : null}
            <button
              type="button"
              className="tour__next"
              data-action="tour-next"
              onClick={() => (last ? onDone() : onStep(step + 1))}
            >
              {last ? "Done" : "Next"}
            </button>
          </span>
        </div>
      </div>
    </div>
  );
}
