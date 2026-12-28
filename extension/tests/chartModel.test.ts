import { describe, expect, test } from "bun:test";
import {
  CHART_MAX_CATEGORIES,
  CHART_MAX_SERIES,
  buildChartGeometry,
  chartSummary,
  chartTableRows,
  formatChartValue,
  niceTicks,
  parseChartSpec,
} from "../src/workspace/chartModel";

const spec = (input: unknown) => parseChartSpec(JSON.stringify(input));

describe("chart spec parsing", () => {
  test("parses a multi-series bar chart with defaults", () => {
    const parsed = spec({
      type: "bar",
      title: "Last eight 5Ks",
      unit: "min",
      categories: ["Sep 1", "Sep 8"],
      series: [
        { name: "2026", values: [24.5, 23.9] },
        { name: "Goal", values: [24, 24] },
      ],
      stacked: true,
    });
    expect(parsed?.type).toBe("bar");
    expect(parsed?.stacked).toBe(true);
    expect(parsed?.unit).toBe("min");
    expect(parsed?.series[0]?.values).toEqual([24.5, 23.9]);
    expect(parsed?.series[1]?.name).toBe("Goal");
  });

  test("accepts top-level values and labels as a one-series chart", () => {
    const parsed = spec({ type: "pie", title: "Share", labels: ["A", "B"], values: [3, 1] });
    expect(parsed?.categories).toEqual(["A", "B"]);
    expect(parsed?.series).toHaveLength(1);
    expect(parsed?.series[0]?.values).toEqual([3, 1]);
  });

  test("fills missing and non-finite values with null", () => {
    const parsed = spec({
      type: "line",
      categories: ["A", "B", "C"],
      series: [{ name: "S", values: [1, "x", 3, 9] }],
    });
    expect(parsed?.series[0]?.values).toEqual([1, null, 3]);
  });

  test("rejects unknown types, empty data, and all-zero pie charts", () => {
    expect(spec({ type: "radar", categories: ["A"], series: [{ values: [1] }] })).toBeNull();
    expect(spec({ type: "bar", categories: [], series: [{ values: [1] }] })).toBeNull();
    expect(spec({ type: "bar", categories: ["A"], series: [] })).toBeNull();
    expect(spec({ type: "pie", categories: ["A", "B"], values: [0, 0] })).toBeNull();
    expect(spec({ type: "bar", categories: ["A"], series: [{ values: [1] }], stacked: true })?.stacked).toBe(
      true,
    );
    expect(spec({ type: "line", categories: ["A"], series: [{ values: [1] }], stacked: true })?.stacked).toBe(
      false,
    );
  });

  test("caps categories and series and records the original counts", () => {
    const categories = Array.from({ length: 40 }, (_, index) => `C${index}`);
    const series = Array.from({ length: 12 }, (_, index) => ({
      name: `S${index}`,
      values: categories.map((_, valueIndex) => valueIndex + index),
    }));
    const parsed = spec({ type: "bar", categories, series });
    expect(parsed?.categories).toHaveLength(CHART_MAX_CATEGORIES);
    expect(parsed?.series).toHaveLength(CHART_MAX_SERIES);
    expect(parsed?.totalCategories).toBe(40);
    expect(parsed?.totalSeries).toBe(12);
  });
});

describe("chart geometry", () => {
  test("draws grouped bars for each visible series and reshapes when one is hidden", () => {
    const parsed = spec({
      type: "bar",
      categories: ["A", "B"],
      series: [
        { name: "S1", values: [1, 2] },
        { name: "S2", values: [3, 4] },
      ],
    });
    if (!parsed) throw new Error("expected spec");
    const full = buildChartGeometry(parsed);
    expect(full.bars).toHaveLength(4);
    const hidden = buildChartGeometry(parsed, new Set([1]));
    expect(hidden.bars).toHaveLength(2);
    expect(hidden.bars.every((bar) => bar.seriesIndex === 0)).toBe(true);
    expect(full.yMin).toBeLessThanOrEqual(0);
    expect(full.yMax).toBeGreaterThanOrEqual(4);
  });

  test("stacks bar bands on the same x for the same category", () => {
    const parsed = spec({
      type: "bar",
      stacked: true,
      categories: ["A"],
      series: [
        { name: "S1", values: [1] },
        { name: "S2", values: [2] },
      ],
    });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    expect(geometry.bars).toHaveLength(2);
    expect(geometry.bars[0]?.x).toBe(geometry.bars[1]?.x);
    const [first, second] = geometry.bars;
    if (!first || !second) throw new Error("expected two bars");
    expect(second.y + second.height).toBeCloseTo(first.y, 5);
  });

  test("a single line point keeps its point and a closed area path", () => {
    const parsed = spec({
      type: "area",
      categories: ["A"],
      series: [{ name: "S", values: [5] }],
    });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    expect(geometry.lines).toHaveLength(1);
    expect(geometry.lines[0]?.points).toHaveLength(1);
    expect(geometry.lines[0]?.d.startsWith("M ")).toBe(true);
    expect(geometry.areas[0]?.d.endsWith("Z")).toBe(true);
  });

  test("a point with no drawn neighbour is marked isolated and breaks the line", () => {
    const parsed = spec({
      type: "line",
      categories: ["A", "B", "C", "D"],
      series: [{ name: "S", values: [1, null, 4, 5] }],
    });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    const points = geometry.lines[0]?.points ?? [];
    expect(points.map((point) => point.categoryIndex)).toEqual([0, 2, 3]);
    expect(points.map((point) => point.isolated)).toEqual([true, false, false]);
    expect(geometry.lines[0]?.d.match(/M /g)).toHaveLength(2);
  });

  test("an area chart splits fills across gaps instead of bridging them", () => {
    const parsed = spec({
      type: "area",
      categories: ["A", "B", "C", "D", "E"],
      series: [{ name: "S", values: [1, 2, null, 4, 5] }],
    });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    expect(geometry.areas).toHaveLength(2);
    expect(geometry.areas.every((area) => area.d.endsWith("Z"))).toBe(true);
    expect(geometry.areas[0]?.d.match(/M /g)).toHaveLength(1);
  });

  test("pie slices sum to a full turn and hiding a part removes it", () => {
    const parsed = spec({ type: "donut", categories: ["A", "B", "C"], values: [3, 2, 1] });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    expect(geometry.slices).toHaveLength(3);
    expect(geometry.slices.reduce((sum, slice) => sum + slice.percent, 0)).toBeCloseTo(1, 5);
    expect(geometry.pie?.inner).toBeGreaterThan(0);
    const hidden = buildChartGeometry(parsed, new Set([1]));
    expect(hidden.slices).toHaveLength(2);
  });

  test("a single pie slice draws a full circle without breaking the path", () => {
    const parsed = spec({ type: "pie", categories: ["Only"], values: [7] });
    if (!parsed) throw new Error("expected spec");
    const geometry = buildChartGeometry(parsed);
    expect(geometry.slices).toHaveLength(1);
    expect(geometry.slices[0]?.d).toContain("A ");
  });

  test("nice ticks cover the domain and value formatting keeps units readable", () => {
    const ticks = niceTicks(0, 37, 5);
    expect(ticks[0]).toBeLessThanOrEqual(0);
    expect(ticks[ticks.length - 1]).toBeGreaterThanOrEqual(37);
    expect(ticks.length).toBeLessThanOrEqual(12);
    expect(formatChartValue(2, "%")).toBe("2%");
    expect(formatChartValue(24.5, "min")).toBe("24.5 min");
    expect(formatChartValue(3, "")).toBe("3");
  });

  test("the summary and data table describe the chart without drawing", () => {
    const parsed = spec({
      type: "line",
      title: "5K times",
      unit: "min",
      categories: ["A", "B"],
      series: [{ name: "2026", values: [24, 23] }],
    });
    if (!parsed) throw new Error("expected spec");
    expect(chartSummary(parsed)).toContain("line chart");
    expect(chartSummary(parsed)).toContain("2 categories");
    const table = chartTableRows(parsed);
    expect(table.headers).toEqual(["2026"]);
    expect(table.rows[0]).toEqual({ label: "A", cells: ["24 min"] });
    const pie = spec({ type: "pie", categories: ["A", "B"], values: [1, 3] });
    if (!pie) throw new Error("expected pie");
    expect(chartTableRows(pie).rows[1]?.cells[1]).toBe("75%");
  });
});
