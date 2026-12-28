import { useMemo, useState } from "react";
import { CodeIcon, EyeOpenIcon } from "@radix-ui/react-icons";
import {
  CHART_COLOR_COUNT,
  buildChartGeometry,
  chartSummary,
  chartTableRows,
  formatChartValue,
  isPieChart,
  type ChartSpec,
} from "./chartModel";

type Hover = { seriesIndex: number; categoryIndex: number } | null;

function colorVar(index: number): string {
  return `var(--chart-${(index % CHART_COLOR_COUNT) + 1})`;
}

function sameHover(left: Hover, right: Hover): boolean {
  if (!left || !right) return left === right;
  return left.seriesIndex === right.seriesIndex && left.categoryIndex === right.categoryIndex;
}

/// One declared chart: bar, line, area, pie, or donut. Draws inline SVG from
/// the spec, toggles series from the legend, shows the hovered value in a
/// fixed-height readout, and keeps the source one click away.
export function ChartBlock({ spec, source }: { spec: ChartSpec; source: string }) {
  const [hidden, setHidden] = useState<Set<number>>(() => new Set());
  const [hover, setHover] = useState<Hover>(null);
  const [pinned, setPinned] = useState<Hover>(null);
  const [showCode, setShowCode] = useState(false);
  const pie = isPieChart(spec.type);
  const geometry = useMemo(() => buildChartGeometry(spec, hidden), [hidden, spec]);
  const table = useMemo(() => chartTableRows(spec), [spec]);
  const active = hover ?? pinned;

  const legend = pie
    ? spec.categories.map((label, index) => ({ key: index, label, color: colorVar(index) }))
    : spec.series.map((series, index) => ({ key: index, label: series.name, color: colorVar(index) }));

  const toggleLegend = (key: number) => {
    setHidden((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
    setHover(null);
    setPinned(null);
  };

  const markHover = (next: NonNullable<Hover>) => {
    setHover(next);
  };

  const markLeave = (next: NonNullable<Hover>) => {
    setHover((current) => (sameHover(current, next) ? null : current));
  };

  const markClick = (next: NonNullable<Hover>) => {
    setPinned((current) => (sameHover(current, next) ? null : next));
  };

  const readout = (() => {
    if (!active) {
      return <span className="chart__readout-hint">Hover or focus a mark for its value</span>;
    }
    if (pie) {
      const slice = geometry.slices.find((entry) => entry.categoryIndex === active.categoryIndex);
      const label = spec.categories[active.categoryIndex] ?? "";
      const value = slice?.value ?? spec.series[0]?.values[active.categoryIndex] ?? 0;
      const percent = slice ? `${Math.round(slice.percent * 1000) / 10}%` : "";
      return (
        <>
          <span className="chart__readout-label">{label}</span>
          <span className="chart__readout-value">
            {formatChartValue(value, spec.unit)}
            {percent ? ` (${percent})` : ""}
          </span>
        </>
      );
    }
    const series = spec.series[active.seriesIndex];
    const label = spec.categories[active.categoryIndex] ?? "";
    const value = series?.values[active.categoryIndex] ?? 0;
    return (
      <>
        <span className="chart__readout-label">{label}</span>
        <span className="chart__readout-value">
          <span className="chart__readout-series">{series?.name}</span>
          {formatChartValue(value ?? 0, spec.unit)}
        </span>
      </>
    );
  })();

  const empty = !pie && geometry.bars.length === 0 && geometry.lines.length === 0;

  return (
    <figure className="rich-block rich-block--chart" data-rich-block="chart" data-chart-type={spec.type}>
      <div className="rich-block__header">
        <span className="rich-block__label">Chart</span>
        {spec.title ? <span className="rich-block__title">{spec.title}</span> : null}
        <button
          type="button"
          className="rich-block__toggle"
          data-action="toggle-rich-code"
          aria-expanded={showCode}
          onClick={() => setShowCode((value) => !value)}
        >
          {showCode ? (
            <EyeOpenIcon aria-hidden width={12} height={12} />
          ) : (
            <CodeIcon aria-hidden width={12} height={12} />
          )}
          {showCode ? "Show chart" : "Show code"}
        </button>
      </div>
      {showCode ? (
        <pre className="rich-block__code">
          <code>{source}</code>
        </pre>
      ) : (
        <>
          {legend.length > 1 || pie ? (
            <div className="chart__legend" role="group" aria-label={pie ? "Parts" : "Series"}>
              {legend.map((entry) => {
                const visible = !hidden.has(entry.key);
                return (
                  <button
                    key={entry.key}
                    type="button"
                    className="chart__legend-item"
                    data-chart-legend={entry.key}
                    aria-pressed={visible}
                    onClick={() => toggleLegend(entry.key)}
                  >
                    <span
                      className="chart__swatch"
                      style={{ background: entry.color }}
                      aria-hidden="true"
                    />
                    <span className="chart__legend-label">{entry.label}</span>
                  </button>
                );
              })}
            </div>
          ) : null}
          {empty ? (
            <p className="chart__empty">No series shown.</p>
          ) : (
            <div className="chart__canvas" onMouseLeave={() => setHover(null)}>
              <svg
                className="chart__svg"
                viewBox={`0 0 ${geometry.width} ${geometry.height}`}
                role="img"
                aria-label={chartSummary(spec)}
              >
                <title>{chartSummary(spec)}</title>
                {pie ? (
                  <g>
                    {(geometry.pie ? geometry.slices : []).map((slice) => {
                      const label = spec.categories[slice.categoryIndex] ?? "";
                      const dimmed =
                        active !== null && active.categoryIndex !== slice.categoryIndex;
                      return (
                        <path
                          key={slice.categoryIndex}
                          d={slice.d}
                          className="chart__slice"
                          data-chart-mark={slice.categoryIndex}
                          fill={colorVar(slice.categoryIndex)}
                          fillRule="evenodd"
                          fillOpacity={dimmed ? 0.35 : 1}
                          tabIndex={0}
                          aria-label={`${label}: ${formatChartValue(slice.value, spec.unit)}`}
                          onMouseEnter={() =>
                            markHover({ seriesIndex: 0, categoryIndex: slice.categoryIndex })
                          }
                          onMouseLeave={() =>
                            markLeave({ seriesIndex: 0, categoryIndex: slice.categoryIndex })
                          }
                          onFocus={() =>
                            markHover({ seriesIndex: 0, categoryIndex: slice.categoryIndex })
                          }
                          onBlur={() =>
                            markLeave({ seriesIndex: 0, categoryIndex: slice.categoryIndex })
                          }
                          onClick={() =>
                            markClick({ seriesIndex: 0, categoryIndex: slice.categoryIndex })
                          }
                        />
                      );
                    })}
                  </g>
                ) : (
                  <g>
                    {geometry.ticks.map((tick) => (
                      <g key={tick.value}>
                        <line
                          className={tick.value === 0 ? "chart__zero" : "chart__grid"}
                          x1={geometry.plot.left}
                          x2={geometry.plot.right}
                          y1={tick.y}
                          y2={tick.y}
                        />
                        <text
                          className="chart__axis"
                          x={geometry.plot.left - 8}
                          y={tick.y + 3}
                          textAnchor="end"
                        >
                          {tick.label}
                        </text>
                      </g>
                    ))}
                    {geometry.xLabels.map((label) => (
                      <text
                        key={label.index}
                        className="chart__axis"
                        x={label.x}
                        y={geometry.height - 8}
                        textAnchor="middle"
                      >
                        {label.text}
                      </text>
                    ))}
                    {geometry.areas.map((area, index) => (
                      <path
                        key={`${area.seriesIndex}:${index}`}
                        className="chart__area"
                        d={area.d}
                        fill={colorVar(area.seriesIndex)}
                      />
                    ))}
                    {geometry.lines.map((line) => (
                      <path
                        key={line.seriesIndex}
                        className="chart__line"
                        d={line.d}
                        fill="none"
                        stroke={colorVar(line.seriesIndex)}
                        strokeWidth={2}
                        strokeLinecap="butt"
                        strokeLinejoin="miter"
                      />
                    ))}
                    {geometry.lines.flatMap((line) =>
                      line.points.map((point) => {
                        const activePoint =
                          active !== null &&
                          active.seriesIndex === line.seriesIndex &&
                          active.categoryIndex === point.categoryIndex;
                        const size = activePoint ? 9 : 6;
                        return (
                          <rect
                            key={`${line.seriesIndex}:${point.categoryIndex}`}
                            className="chart__point"
                            data-chart-mark={point.categoryIndex}
                            data-chart-isolated={point.isolated ? "true" : undefined}
                            x={point.x - size / 2}
                            y={point.y - size / 2}
                            width={size}
                            height={size}
                            fill={colorVar(line.seriesIndex)}
                            tabIndex={0}
                            aria-label={`${spec.categories[point.categoryIndex] ?? ""}: ${formatChartValue(
                              point.value,
                              spec.unit,
                            )}`}
                            onMouseEnter={() =>
                              markHover({
                                seriesIndex: line.seriesIndex,
                                categoryIndex: point.categoryIndex,
                              })
                            }
                            onMouseLeave={() =>
                              markLeave({
                                seriesIndex: line.seriesIndex,
                                categoryIndex: point.categoryIndex,
                              })
                            }
                            onFocus={() =>
                              markHover({
                                seriesIndex: line.seriesIndex,
                                categoryIndex: point.categoryIndex,
                              })
                            }
                            onBlur={() =>
                              markLeave({
                                seriesIndex: line.seriesIndex,
                                categoryIndex: point.categoryIndex,
                              })
                            }
                            onClick={() =>
                              markClick({
                                seriesIndex: line.seriesIndex,
                                categoryIndex: point.categoryIndex,
                              })
                            }
                          />
                        );
                      }),
                    )}
                    {geometry.bars.map((bar) => {
                      const activeBar =
                        active !== null &&
                        active.seriesIndex === bar.seriesIndex &&
                        active.categoryIndex === bar.categoryIndex;
                      return (
                        <rect
                          key={`${bar.seriesIndex}:${bar.categoryIndex}`}
                          className="chart__bar"
                          data-chart-mark={bar.categoryIndex}
                          x={bar.x}
                          y={bar.y}
                          width={bar.width}
                          height={Math.max(1, bar.height)}
                          fill={colorVar(bar.seriesIndex)}
                          stroke={activeBar ? "var(--canvas-text)" : "none"}
                          strokeWidth={activeBar ? 1.5 : 0}
                          tabIndex={0}
                          aria-label={`${spec.categories[bar.categoryIndex] ?? ""}: ${formatChartValue(
                            bar.value,
                            spec.unit,
                          )}`}
                          onMouseEnter={() =>
                            markHover({
                              seriesIndex: bar.seriesIndex,
                              categoryIndex: bar.categoryIndex,
                            })
                          }
                          onMouseLeave={() =>
                            markLeave({
                              seriesIndex: bar.seriesIndex,
                              categoryIndex: bar.categoryIndex,
                            })
                          }
                          onFocus={() =>
                            markHover({
                              seriesIndex: bar.seriesIndex,
                              categoryIndex: bar.categoryIndex,
                            })
                          }
                          onBlur={() =>
                            markLeave({
                              seriesIndex: bar.seriesIndex,
                              categoryIndex: bar.categoryIndex,
                            })
                          }
                          onClick={() =>
                            markClick({
                              seriesIndex: bar.seriesIndex,
                              categoryIndex: bar.categoryIndex,
                            })
                          }
                        />
                      );
                    })}
                  </g>
                )}
              </svg>
              <div className="chart__readout" role="status" data-chart-readout>
                {readout}
              </div>
            </div>
          )}
          <details className="chart__data">
            <summary>Data table</summary>
            <div className="chart__data-wrap">
              <table>
                <thead>
                  <tr>
                    <th scope="col">Category</th>
                    {table.headers.map((header) => (
                      <th key={header} scope="col">
                        {header}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {table.rows.map((row) => (
                    <tr key={row.label}>
                      <th scope="row">{row.label}</th>
                      {row.cells.map((cell, index) => (
                        <td key={index}>{cell}</td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </details>
        </>
      )}
    </figure>
  );
}
