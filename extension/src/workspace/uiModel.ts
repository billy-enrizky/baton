/// Declarative interactive blocks inside fenced `ui` blocks. The model writes
/// a small JSON card; the extension renders native controls. No model-authored
/// JavaScript runs, and buttons only insert a prompt, open a URL through the
/// tab broker, or copy text.

export const UI_MAX_BLOCKS = 6;
export const UI_MAX_ITEMS = 20;
export const UI_MAX_SLIDER_LABELS = 8;

export type UiTone = "info" | "tip" | "warning" | "danger";

export type UiCallout = {
  type: "callout";
  tone: UiTone;
  title: string;
  text: string;
};

export type UiStats = {
  type: "stats";
  title: string;
  items: Array<{ label: string; value: string; hint: string }>;
};

export type UiChecklist = {
  type: "checklist";
  title: string;
  items: Array<{ label: string; done: boolean }>;
};

export type UiProgress = {
  type: "progress";
  title: string;
  segments: Array<{ label: string; value: number }>;
};

export type UiSlider = {
  type: "slider";
  title: string;
  label: string;
  min: number;
  max: number;
  step: number;
  value: number;
  unit: string;
  caption: string;
  labels: Array<{ at: number; text: string }>;
};

export type UiButtonAction = "prompt" | "url" | "copy";

export type UiButton = {
  label: string;
  action: UiButtonAction;
  value: string;
};

export type UiButtons = {
  type: "buttons";
  title: string;
  items: UiButton[];
};

export type UiBlock =
  | UiCallout
  | UiStats
  | UiChecklist
  | UiProgress
  | UiSlider
  | UiButtons;

export type UiSpec = {
  title: string;
  blocks: UiBlock[];
};

const TONES: readonly UiTone[] = ["info", "tip", "warning", "danger"];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function boundedText(value: unknown, fallback: string, max: number): string {
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (!trimmed) return fallback;
    return trimmed.length > max ? `${trimmed.slice(0, max - 1)}…` : trimmed;
  }
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  return fallback;
}

function finite(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function httpUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  return parsed.toString();
}

function parseCallout(raw: Record<string, unknown>): UiCallout | null {
  const text = boundedText(raw.text, "", 400);
  if (!text) return null;
  const tone = typeof raw.tone === "string" ? (raw.tone.trim().toLowerCase() as UiTone) : "info";
  return {
    type: "callout",
    tone: TONES.includes(tone) ? tone : "info",
    title: boundedText(raw.title, "", 60),
    text,
  };
}

function parseStats(raw: Record<string, unknown>): UiStats | null {
  const rawItems = Array.isArray(raw.items) ? raw.items : [];
  const items: UiStats["items"] = [];
  for (const entry of rawItems.slice(0, UI_MAX_ITEMS)) {
    if (!isRecord(entry)) continue;
    const label = boundedText(entry.label, "", 40);
    const value = boundedText(entry.value, "", 24);
    if (!label || !value) continue;
    items.push({ label, value, hint: boundedText(entry.hint, "", 80) });
  }
  if (items.length === 0) return null;
  return { type: "stats", title: boundedText(raw.title, "", 60), items };
}

function parseChecklist(raw: Record<string, unknown>): UiChecklist | null {
  const rawItems = Array.isArray(raw.items) ? raw.items : [];
  const items: UiChecklist["items"] = [];
  for (const entry of rawItems.slice(0, UI_MAX_ITEMS)) {
    if (typeof entry === "string") {
      const label = boundedText(entry, "", 80);
      if (label) items.push({ label, done: false });
      continue;
    }
    if (!isRecord(entry)) continue;
    const label = boundedText(entry.label, "", 80);
    if (!label) continue;
    items.push({ label, done: entry.done === true || entry.checked === true });
  }
  if (items.length === 0) return null;
  return { type: "checklist", title: boundedText(raw.title, "", 60), items };
}

function parseProgress(raw: Record<string, unknown>): UiProgress | null {
  const rawSegments = Array.isArray(raw.segments) ? raw.segments : [];
  const segments: UiProgress["segments"] = [];
  for (const entry of rawSegments.slice(0, UI_MAX_ITEMS)) {
    if (!isRecord(entry)) continue;
    const value = finite(entry.value);
    if (value === null || value <= 0) continue;
    segments.push({
      label: boundedText(entry.label, `Part ${segments.length + 1}`, 40),
      value,
    });
  }
  if (segments.length === 0) return null;
  return { type: "progress", title: boundedText(raw.title, "", 60), segments };
}

function parseSlider(raw: Record<string, unknown>): UiSlider | null {
  const min = finite(raw.min);
  const max = finite(raw.max);
  if (min === null || max === null || max <= min) return null;
  const rawStep = finite(raw.step);
  const step = rawStep !== null && rawStep > 0 ? rawStep : 1;
  const rawValue = finite(raw.value);
  const value = Math.min(max, Math.max(min, rawValue ?? min));
  const rawLabels = Array.isArray(raw.labels) ? raw.labels : [];
  const labels: UiSlider["labels"] = [];
  for (const entry of rawLabels.slice(0, UI_MAX_SLIDER_LABELS)) {
    if (!isRecord(entry)) continue;
    const at = finite(entry.at);
    const text = boundedText(entry.text ?? entry.label, "", 24);
    if (at === null || !text) continue;
    labels.push({ at: Math.min(max, Math.max(min, at)), text });
  }
  labels.sort((left, right) => left.at - right.at);
  const title = boundedText(raw.title, "", 60);
  return {
    type: "slider",
    title,
    label: boundedText(raw.label, title || "Value", 60),
    min,
    max,
    step,
    value,
    unit: boundedText(raw.unit, "", 10),
    caption: boundedText(raw.caption, "", 200),
    labels,
  };
}

function parseButtons(raw: Record<string, unknown>): UiButtons | null {
  const rawItems = Array.isArray(raw.items) ? raw.items : [];
  const items: UiButton[] = [];
  for (const entry of rawItems.slice(0, UI_MAX_ITEMS)) {
    if (!isRecord(entry)) continue;
    const label = boundedText(entry.label, "", 40);
    if (!label) continue;
    const prompt = boundedText(entry.prompt, "", 600);
    if (prompt) {
      items.push({ label, action: "prompt", value: prompt });
      continue;
    }
    const url = httpUrl(entry.url);
    if (url) {
      items.push({ label, action: "url", value: url });
      continue;
    }
    const copy = boundedText(entry.copy, "", 600);
    if (copy) items.push({ label, action: "copy", value: copy });
  }
  if (items.length === 0) return null;
  return { type: "buttons", title: boundedText(raw.title, "", 60), items };
}

function parseBlock(raw: unknown): UiBlock | null {
  if (!isRecord(raw)) return null;
  const kind = typeof raw.type === "string" ? raw.type.trim().toLowerCase() : "";
  switch (kind) {
    case "callout":
      return parseCallout(raw);
    case "stats":
      return parseStats(raw);
    case "checklist":
    case "todo":
      return parseChecklist(raw);
    case "progress":
    case "breakdown":
      return parseProgress(raw);
    case "slider":
    case "range":
      return parseSlider(raw);
    case "buttons":
    case "actions":
      return parseButtons(raw);
    default:
      return null;
  }
}

export function parseUiSpec(source: string): UiSpec | null {
  let raw: unknown;
  try {
    raw = JSON.parse(source);
  } catch {
    return null;
  }
  if (!isRecord(raw)) return null;
  const rawBlocks = Array.isArray(raw.blocks)
    ? raw.blocks
    : Array.isArray(raw.items) && typeof raw.type !== "string"
      ? raw.items
      : [raw];
  const blocks: UiBlock[] = [];
  for (const entry of rawBlocks.slice(0, UI_MAX_BLOCKS)) {
    const block = parseBlock(entry);
    if (block) blocks.push(block);
  }
  if (blocks.length === 0) return null;
  return { title: boundedText(raw.title, "", 60), blocks };
}

/// The label closest to the value, or `value + unit` when the slider has no
/// labels. Ties keep the earlier label.
export function sliderLabelAt(labels: UiSlider["labels"], value: number): string {
  let best: { at: number; text: string } | null = null;
  for (const label of labels) {
    if (label.at <= value) best = label;
  }
  if (best) return best.text;
  return labels[0]?.text ?? "";
}

export function sliderPercent(slider: Pick<UiSlider, "min" | "max">, value: number): number {
  const span = slider.max - slider.min;
  if (span <= 0) return 0;
  return Math.min(100, Math.max(0, ((value - slider.min) / span) * 100));
}

export function sliderValueText(slider: Pick<UiSlider, "labels" | "unit">, value: number): string {
  const label = sliderLabelAt(slider.labels, value);
  if (label) return label;
  const rounded = Math.round(value * 100) / 100;
  const number = String(rounded);
  if (!slider.unit) return number;
  if (/^[%°]/.test(slider.unit)) return `${number}${slider.unit}`;
  return `${number} ${slider.unit}`;
}

export function uiBlockSummary(block: UiBlock): string {
  switch (block.type) {
    case "checklist": {
      const done = block.items.filter((item) => item.done).length;
      return `${done} of ${block.items.length} done`;
    }
    case "progress": {
      const total = block.segments.reduce((sum, segment) => sum + segment.value, 0);
      return `${block.segments.length} parts, total ${Math.round(total * 100) / 100}`;
    }
    case "stats":
      return `${block.items.length} ${block.items.length === 1 ? "stat" : "stats"}`;
    case "slider":
      return `Slider ${block.min} to ${block.max}`;
    case "callout":
      return block.title || block.tone;
    case "buttons":
      return `${block.items.length} ${block.items.length === 1 ? "action" : "actions"}`;
  }
}
