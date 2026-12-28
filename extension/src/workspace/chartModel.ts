/// Declarative chart specs inside fenced `chart` blocks. The model writes
/// JSON data, never code, so the extension can draw a chart under the MV3
/// content security policy without running anything the model authored.

export const CHART_WIDTH = 640;
export const CHART_HEIGHT = 220;
export const CHART_MAX_CATEGORIES = 24;
export const CHART_MAX_SERIES = 8;
export const CHART_COLOR_COUNT = 8;
export const CHART_PAD = { top: 16, right: 14, bottom: 30, left: 46 };

export type ChartType = "bar" | "line" | "area" | "pie" | "donut";

export type ChartSeries = {
  name: string;
  values: Array<number | null>;
};

export type ChartSpec = {
  type: ChartType;
  title: string;
  unit: string;
  categories: string[];
  series: ChartSeries[];
  stacked: boolean;
  totalCategories: number;
  totalSeries: number;
};

export type ChartTick = { value: number; y: number; label: string };
export type ChartXLabel = { x: number; text: string; index: number };
export type ChartBar = {
  x: number;
  y: number;
  width: number;
  height: number;
  categoryIndex: number;
  seriesIndex: number;
  value: number;
};
export type ChartPoint = {
  x: number;
  y: number;
  value: number;
  categoryIndex: number;
  isolated: boolean;
};
export type ChartLine = { seriesIndex: number; d: string; points: ChartPoint[] };
export type ChartSlice = { d: string; categoryIndex: number; value: number; percent: number };
export type ChartPieBox = { cx: number; cy: number; outer: number; inner: number };

export type ChartGeometry = {
  type: ChartType;
  width: number;
  height: number;
  plot: { left: number; right: number; top: number; bottom: number; width: number; height: number };
  yMin: number;
  yMax: number;
  zeroY: number;
  ticks: ChartTick[];
  xLabels: ChartXLabel[];
  bars: ChartBar[];
  lines: ChartLine[];
  areas: Array<{ seriesIndex: number; d: string }>;
  slices: ChartSlice[];
  pie: ChartPieBox | null;
};

const CHART_TYPES: readonly ChartType[] = ["bar", "line", "area", "pie", "donut"];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function boundedText(value: unknown, fallback: string, max: number): string {
  if (typeof value !== "string") return fallback;
  const trimmed = value.trim();
  if (!trimmed) return fallback;
  return trimmed.length > max ? `${trimmed.slice(0, max - 1)}…` : trimmed;
}

function finite(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function isPieChart(type: ChartType): boolean {
  return type === "pie" || type === "donut";
}

export function parseChartSpec(source: string): ChartSpec | null {
  let raw: unknown;
  try {
    raw = JSON.parse(source);
  } catch {
    return null;
  }
  if (!isRecord(raw)) return null;
  const rawType = typeof raw.type === "string" ? raw.type.trim().toLowerCase() : "";
  if (!CHART_TYPES.includes(rawType as ChartType)) return null;
  const type = rawType as ChartType;

  const rawCategories = Array.isArray(raw.categories)
    ? raw.categories
    : Array.isArray(raw.labels)
      ? raw.labels
      : [];
  const allCategories = rawCategories
    .map((entry) => boundedText(entry, "", 40))
    .filter((entry) => entry.length > 0);
  const topLevelValues = Array.isArray(raw.values) ? raw.values : null;
  const categories =
    allCategories.length > 0
      ? allCategories.slice(0, CHART_MAX_CATEGORIES)
      : (topLevelValues ?? [])
          .slice(0, CHART_MAX_CATEGORIES)
          .map((_, index) => `Item ${index + 1}`);
  if (categories.length === 0) return null;

  const rawSeries = Array.isArray(raw.series)
    ? raw.series
    : topLevelValues
      ? [{ name: raw.label ?? raw.name ?? "Value", values: topLevelValues }]
      : [];
  if (rawSeries.length === 0) return null;

  const series: ChartSeries[] = [];
  for (const [index, entry] of rawSeries.slice(0, CHART_MAX_SERIES).entries()) {
    if (!isRecord(entry)) continue;
    const rawValues = Array.isArray(entry.values)
      ? entry.values
      : Array.isArray(entry.data)
        ? entry.data
        : [];
    const values = categories.map((_, valueIndex) => finite(rawValues[valueIndex]));
    if (values.every((value) => value === null)) continue;
    if (isPieChart(type) && values.every((value) => value === null || value <= 0)) continue;
    series.push({
      name: boundedText(entry.name, `Series ${index + 1}`, 32),
      values,
    });
  }
  if (series.length === 0) return null;

  return {
    type,
    title: boundedText(raw.title, "", 80),
    unit: boundedText(raw.unit, "", 10),
    categories,
    series,
    stacked: type === "bar" && raw.stacked === true,
    totalCategories: Math.max(allCategories.length, topLevelValues?.length ?? 0, categories.length),
    totalSeries: Math.max(rawSeries.length, series.length),
  };
}

export function roundChartNumber(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.round(value * 100) / 100;
}

export function formatChartNumber(value: number): string {
  const rounded = roundChartNumber(value);
  if (Number.isInteger(rounded)) return String(rounded);
  return String(rounded).replace(/0+$/, "").replace(/\.$/, "");
}

export function formatChartValue(value: number, unit: string): string {
  const number = formatChartNumber(value);
  if (!unit) return number;
  if (/^[%°]/.test(unit)) return `${number}${unit}`;
  return `${number} ${unit}`;
}

/// Nice, evenly spaced ticks that cover the domain without more than a
/// handful of labels on a 220px-tall plot.
export function niceTicks(min: number, max: number, target = 5): number[] {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [0];
  if (min === max) {
    const pad = Math.abs(min) > 0 ? Math.abs(min) * 0.1 : 1;
    return niceTicks(min - pad, max + pad, target);
  }
  const span = max - min;
  const rawStep = span / Math.max(1, target - 1);
  const magnitude = Math.pow(10, Math.floor(Math.log10(rawStep)));
  const normalized = rawStep / magnitude;
  const step =
    (normalized <= 1 ? 1 : normalized <= 2 ? 2 : normalized <= 2.5 ? 2.5 : normalized <= 5 ? 5 : 10) *
    magnitude;
  const start = Math.floor(min / step) * step;
  const end = Math.ceil(max / step) * step;
  const ticks: number[] = [];
  for (let value = start; value <= end + step / 2 && ticks.length < 12; value += step) {
    ticks.push(roundChartNumber(value));
  }
  return ticks;
}

function polar(cx: number, cy: number, radius: number, angle: number): { x: number; y: number } {
  return { x: cx + radius * Math.cos(angle), y: cy + radius * Math.sin(angle) };
}

function slicePath(
  cx: number,
  cy: number,
  outer: number,
  inner: number,
  start: number,
  end: number,
): string {
  const sweep = end - start;
  if (sweep >= Math.PI * 2 - 1e-6) {
    const o1 = polar(cx, cy, outer, 0);
    const o2 = polar(cx, cy, outer, Math.PI);
    const outerCircle = `M ${o1.x} ${o1.y} A ${outer} ${outer} 0 1 1 ${o2.x} ${o2.y} A ${outer} ${outer} 0 1 1 ${o1.x} ${o1.y} Z`;
    if (inner <= 0) return outerCircle;
    const i1 = polar(cx, cy, inner, 0);
    const i2 = polar(cx, cy, inner, Math.PI);
    return `${outerCircle} M ${i1.x} ${i1.y} A ${inner} ${inner} 0 1 0 ${i2.x} ${i2.y} A ${inner} ${inner} 0 1 0 ${i1.x} ${i1.y} Z`;
  }
  const startOuter = polar(cx, cy, outer, start);
  const endOuter = polar(cx, cy, outer, end);
  const large = sweep > Math.PI ? 1 : 0;
  const outerArc = `M ${startOuter.x} ${startOuter.y} A ${outer} ${outer} 0 ${large} 1 ${endOuter.x} ${endOuter.y}`;
  if (inner <= 0) {
    return `${outerArc} L ${cx} ${cy} Z`;
  }
  const endInner = polar(cx, cy, inner, end);
  const startInner = polar(cx, cy, inner, start);
  return `${outerArc} L ${endInner.x} ${endInner.y} A ${inner} ${inner} 0 ${large} 0 ${startInner.x} ${startInner.y} Z`;
}

export function visibleSeriesIndexes(spec: ChartSpec, hidden: ReadonlySet<number>): number[] {
  const visible: number[] = [];
  for (let index = 0; index < spec.series.length; index += 1) {
    if (!hidden.has(index)) visible.push(index);
  }
  return visible;
}

export function buildChartGeometry(
  spec: ChartSpec,
  hidden: ReadonlySet<number> = new Set(),
): ChartGeometry {
  const width = CHART_WIDTH;
  const height = CHART_HEIGHT;
  const left = CHART_PAD.left;
  const right = width - CHART_PAD.right;
  const top = CHART_PAD.top;
  const bottom = height - CHART_PAD.bottom;
  const plotWidth = right - left;
  const plotHeight = bottom - top;
  const plot = { left, right, top, bottom, width: plotWidth, height: plotHeight };

  if (isPieChart(spec.type)) {
    const cx = width / 2;
    const cy = top + plotHeight / 2;
    const outer = Math.max(10, Math.min(plotWidth, plotHeight) / 2);
    const inner = spec.type === "donut" ? outer * 0.6 : 0;
    const values = spec.series[0]?.values ?? [];
    const visible: number[] = values.map((value, index) =>
      hidden.has(index) || value === null || value <= 0 ? 0 : value,
    );
    const total = visible.reduce((sum, value) => sum + value, 0);
    const slices: ChartSlice[] = [];
    if (total > 0) {
      let angle = -Math.PI / 2;
      for (const [index, value] of visible.entries()) {
        if (value <= 0) continue;
        const sweep = (value / total) * Math.PI * 2;
        const end = angle + sweep;
        slices.push({
          d: slicePath(cx, cy, outer, inner, angle, end),
          categoryIndex: index,
          value,
          percent: value / total,
        });
        angle = end;
      }
    }
    return {
      type: spec.type,
      width,
      height,
      plot,
      yMin: 0,
      yMax: total,
      zeroY: bottom,
      ticks: [],
      xLabels: [],
      bars: [],
      lines: [],
      areas: [],
      slices,
      pie: { cx, cy, outer, inner },
    };
  }

  const hasData = spec.series.some((_, index) => !hidden.has(index));
  const visible = hasData ? visibleSeriesIndexes(spec, hidden) : [];
  let rawMin = 0;
  let rawMax = 0;
  if (visible.length > 0) {
    if (spec.stacked) {
      for (let category = 0; category < spec.categories.length; category += 1) {
        let positive = 0;
        let negative = 0;
        for (const seriesIndex of visible) {
          const value = spec.series[seriesIndex]?.values[category] ?? null;
          if (value === null) continue;
          if (value >= 0) positive += value;
          else negative += value;
        }
        rawMax = Math.max(rawMax, positive);
        rawMin = Math.min(rawMin, negative);
      }
    } else {
      for (const seriesIndex of visible) {
        for (const value of spec.series[seriesIndex]?.values ?? []) {
          if (value === null) continue;
          rawMax = Math.max(rawMax, value);
          rawMin = Math.min(rawMin, value);
        }
      }
    }
  }
  if (rawMax === rawMin) rawMax = rawMin + 1;
  const tickValues = niceTicks(rawMin, rawMax, 5);
  const yMin = tickValues[0] ?? 0;
  const yMax = tickValues[tickValues.length - 1] ?? 1;
  const domain = yMax - yMin || 1;
  const scaleY = (value: number) => bottom - ((value - yMin) / domain) * plotHeight;
  const zeroY = scaleY(0);
  const ticks: ChartTick[] = tickValues.map((value) => ({
    value,
    y: scaleY(value),
    label: formatChartNumber(value),
  }));

  const count = spec.categories.length;
  const band = plotWidth / count;
  const center = (index: number) => left + (index + 0.5) * band;
  const stride = Math.max(1, Math.ceil(count / 8));
  const xLabels: ChartXLabel[] = [];
  for (let index = 0; index < count; index += stride) {
    const text = spec.categories[index] ?? "";
    xLabels.push({
      x: center(index),
      text: text.length > 12 ? `${text.slice(0, 11)}…` : text,
      index,
    });
  }

  const bars: ChartBar[] = [];
  const lines: ChartLine[] = [];
  const areas: Array<{ seriesIndex: number; d: string }> = [];

  if (spec.type === "bar") {
    const groupWidth = Math.min(band * 0.68, 56);
    for (let category = 0; category < count; category += 1) {
      const groupX = center(category) - groupWidth / 2;
      if (spec.stacked) {
        let positiveTop = zeroY;
        let negativeBottom = zeroY;
        for (const seriesIndex of visible) {
          const value = spec.series[seriesIndex]?.values[category] ?? null;
          if (value === null || value === 0) continue;
          const extent = (Math.abs(value) / domain) * plotHeight;
          if (value > 0) {
            bars.push({
              x: groupX,
              y: positiveTop - extent,
              width: groupWidth,
              height: extent,
              categoryIndex: category,
              seriesIndex,
              value,
            });
            positiveTop -= extent;
          } else {
            bars.push({
              x: groupX,
              y: negativeBottom,
              width: groupWidth,
              height: extent,
              categoryIndex: category,
              seriesIndex,
              value,
            });
            negativeBottom += extent;
          }
        }
      } else {
        const gap = 2;
        const barWidth = Math.max(1, (groupWidth - gap * (visible.length - 1)) / Math.max(1, visible.length));
        visible.forEach((seriesIndex, slot) => {
          const value = spec.series[seriesIndex]?.values[category] ?? null;
          if (value === null || value === 0) return;
          const y = scaleY(value);
          bars.push({
            x: groupX + slot * (barWidth + gap),
            y: value > 0 ? y : zeroY,
            width: barWidth,
            height: Math.abs(zeroY - y),
            categoryIndex: category,
            seriesIndex,
            value,
          });
        });
      }
    }
  } else {
    for (const seriesIndex of visible) {
      const values = spec.series[seriesIndex]?.values ?? [];
      const points: ChartPoint[] = [];
      for (let category = 0; category < count; category += 1) {
        const value = values[category] ?? null;
        if (value === null) continue;
        const previous = category > 0 ? values[category - 1] ?? null : null;
        const next = category + 1 < count ? values[category + 1] ?? null : null;
        points.push({
          x: center(category),
          y: scaleY(value),
          value,
          categoryIndex: category,
          isolated: previous === null && next === null,
        });
      }
      if (points.length === 0) continue;
      // A null value breaks the line: consecutive categories connect, gaps
      // start a new subpath so a drawn line never bridges missing data.
      const segments: ChartPoint[][] = [];
      for (const point of points) {
        const current = segments[segments.length - 1];
        if (current && point.categoryIndex === current[current.length - 1]!.categoryIndex + 1) {
          current.push(point);
        } else {
          segments.push([point]);
        }
      }
      const segmentPath = (segment: ChartPoint[]) =>
        segment
          .map((point, index) => `${index === 0 ? "M" : "L"} ${point.x} ${point.y}`)
          .join(" ");
      const d = segments.map(segmentPath).join(" ");
      lines.push({ seriesIndex, d, points });
      if (spec.type === "area") {
        for (const segment of segments) {
          const first = segment[0];
          const last = segment[segment.length - 1];
          if (!first || !last) continue;
          areas.push({
            seriesIndex,
            d: `${segmentPath(segment)} L ${last.x} ${zeroY} L ${first.x} ${zeroY} Z`,
          });
        }
      }
    }
  }

  return {
    type: spec.type,
    width,
    height,
    plot,
    yMin,
    yMax,
    zeroY,
    ticks,
    xLabels,
    bars,
    lines,
    areas,
    slices: [],
    pie: null,
  };
}

export function chartColorIndex(spec: ChartSpec, index: number): number {
  return (isPieChart(spec.type) ? index : index) % CHART_COLOR_COUNT;
}

export function chartSummary(spec: ChartSpec): string {
  const categories = spec.categories.length;
  if (isPieChart(spec.type)) {
    const name = spec.title || "Chart";
    return `${name}: ${categories} ${categories === 1 ? "part" : "parts"}`;
  }
  const series = spec.series.length;
  return `${spec.title || "Chart"}: ${spec.type} chart, ${categories} ${
    categories === 1 ? "category" : "categories"
  }, ${series} ${series === 1 ? "series" : "series"}`;
}

export function chartTableRows(spec: ChartSpec): {
  headers: string[];
  rows: Array<{ label: string; cells: string[] }>;
} {
  if (isPieChart(spec.type)) {
    const values = spec.series[0]?.values ?? [];
    const total = values.reduce<number>((sum, value) => sum + (value ?? 0), 0);
    return {
      headers: [spec.series[0]?.name ?? "Value", "Share"],
      rows: spec.categories.map((label, index) => {
        const value = values[index] ?? 0;
        const share = total > 0 ? `${Math.round((value / total) * 1000) / 10}%` : "0%";
        return { label, cells: [formatChartValue(value, spec.unit), share] };
      }),
    };
  }
  return {
    headers: spec.series.map((series) => series.name),
    rows: spec.categories.map((label, index) => ({
      label,
      cells: spec.series.map((series) => {
        const value = series.values[index];
        return value === null || value === undefined ? "" : formatChartValue(value, spec.unit);
      }),
    })),
  };
}
