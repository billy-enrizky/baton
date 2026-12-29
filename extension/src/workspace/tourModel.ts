/// First-run tour: the steps, the spotlight rectangle around a target, and
/// where the bubble sits next to it. Pure geometry so the component and the
/// tests share one layout rule.

export type TourStep = {
  id: string;
  target: string | null;
  title: string;
  body: string;
};

export const TOUR_STEPS: readonly TourStep[] = [
  {
    id: "composer",
    target: "[data-composer-card]",
    title: "Start a thread",
    body: "Type what you want done. @ mentions tabs or files, / shows commands, and $ shows skills.",
  },
  {
    id: "picker",
    target: '[data-action="open-composer-picker"]',
    title: "Pick the harness",
    body: "Choose the harness, profile, model, and effort. One thread can dispatch parallel subagents.",
  },
  {
    id: "tools",
    target: '[data-action="rail-customize"]',
    title: "Add your tools",
    body: "Add Files, Changes, Usage, and browser tabs to the rail when you want them.",
  },
  {
    id: "project",
    target: '[data-action="toggle-sidebar"]',
    title: "Switch projects",
    body: "Open the sidebar to change folders or start another project.",
  },
  {
    id: "palette",
    target: null,
    title: "Run anything",
    body: "Press Ctrl+K or Cmd+K to run a command, open a file, or jump to a thread.",
  },
];

export const TOUR_DONE_KEY = "tourDone";

export type TourRect = { top: number; left: number; width: number; height: number };
export type TourSize = { width: number; height: number };
export type TourPlacement = "top" | "bottom" | "center";
export type TourBubble = { left: number; top: number; placement: TourPlacement };

export function tourStep(index: number): TourStep | null {
  if (!Number.isInteger(index) || index < 0 || index >= TOUR_STEPS.length) return null;
  return TOUR_STEPS[index] ?? null;
}

/// The highlighted box around a target, padded and clipped to the viewport so
/// it never spills past an edge.
export function tourSpotRect(
  rect: TourRect | null,
  viewport: TourSize,
  pad = 6,
): TourRect | null {
  if (!rect || (rect.width <= 0 && rect.height <= 0)) return null;
  const left = Math.max(0, rect.left - pad);
  const top = Math.max(0, rect.top - pad);
  const right = Math.min(viewport.width, rect.left + rect.width + pad);
  const bottom = Math.min(viewport.height, rect.top + rect.height + pad);
  const width = Math.max(0, right - left);
  const height = Math.max(0, bottom - top);
  if (width <= 0 || height <= 0) return null;
  return { left, top, width, height };
}

/// Places the bubble below the target when there is room, otherwise above,
/// clamped to a margin so a short window never clips it. Without a target the
/// bubble centers in the viewport.
export function tourBubblePosition(
  spot: TourRect | null,
  viewport: TourSize,
  bubble: TourSize,
  gap = 14,
  margin = 16,
): TourBubble {
  const maxLeft = Math.max(margin, viewport.width - margin - bubble.width);
  const maxTop = Math.max(margin, viewport.height - margin - bubble.height);
  if (!spot) {
    return {
      left: Math.min(maxLeft, Math.max(margin, (viewport.width - bubble.width) / 2)),
      top: Math.min(maxTop, Math.max(margin, (viewport.height - bubble.height) / 2)),
      placement: "center",
    };
  }
  const below = spot.top + spot.height + gap;
  const above = spot.top - gap - bubble.height;
  const placement: TourPlacement =
    below + bubble.height <= viewport.height - margin || above < margin ? "bottom" : "top";
  const top = placement === "bottom" ? Math.min(maxTop, below) : Math.min(maxTop, Math.max(margin, above));
  const centered = spot.left + spot.width / 2 - bubble.width / 2;
  const left = Math.min(maxLeft, Math.max(margin, centered));
  return { left, top, placement };
}

export function tourProgressLabel(index: number): string {
  return `${index + 1} of ${TOUR_STEPS.length}`;
}
