import { parseChartSpec, type ChartSpec } from "./chartModel";
import { parseUiSpec, type UiSpec } from "./uiModel";

/// Fenced blocks whose body is a declarative spec the extension renders with
/// native React components. Any other fence, or a spec that fails validation,
/// stays ordinary Markdown so the code block is never lost.
export type RichBlockKind = "chart" | "ui" | "mermaid";

export type MarkdownSegment = { kind: "markdown"; text: string };
export type ChartSegment = { kind: "chart"; source: string; spec: ChartSpec };
export type UiSegment = { kind: "ui"; source: string; spec: UiSpec };
export type MermaidSegment = { kind: "mermaid"; source: string };
export type RichSegment = MarkdownSegment | ChartSegment | UiSegment | MermaidSegment;

const RICH_LANGUAGES: Record<string, RichBlockKind> = {
  chart: "chart",
  "baton-chart": "chart",
  ui: "ui",
  "baton-ui": "ui",
  interactive: "ui",
  mermaid: "mermaid",
};

const FENCE_OPEN = /^ {0,3}(`{3,}|~{3,})[ \t]*(.*)$/;
const FENCE_CLOSE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;

export function richBlockKind(language: string | null | undefined): RichBlockKind | null {
  if (!language) return null;
  const key = language.trim().toLowerCase().split(/\s+/)[0] ?? "";
  return RICH_LANGUAGES[key] ?? null;
}

/// Splits a message into Markdown prose and validated rich blocks. A fence is
/// only removed from the Markdown when its body parses as a spec; a partial or
/// malformed body falls back to the normal highlighted code block.
export function splitRichBlocks(text: string): RichSegment[] {
  const lines = text.split("\n");
  const segments: RichSegment[] = [];
  let markdownStart = 0;
  let index = 0;
  while (index < lines.length) {
    const open = FENCE_OPEN.exec(lines[index] ?? "");
    if (!open) {
      index += 1;
      continue;
    }
    const fence = open[1] ?? "```";
    const marker = fence[0] ?? "`";
    const info = (open[2] ?? "").trim();
    const language = info.split(/\s+/)[0] ?? "";
    let closing = index + 1;
    let closed = false;
    while (closing < lines.length) {
      const close = FENCE_CLOSE.exec(lines[closing] ?? "");
      if (
        close &&
        close[1] &&
        close[1][0] === marker &&
        close[1].length >= fence.length
      ) {
        closed = true;
        break;
      }
      closing += 1;
    }
    const contentEnd = closed ? closing : lines.length;
    const kind = richBlockKind(language);
    if (kind) {
      const source = lines.slice(index + 1, contentEnd).join("\n").trim();
      const spec =
        !source || kind === "mermaid"
          ? null
          : kind === "chart"
            ? parseChartSpec(source)
            : parseUiSpec(source);
      if (kind === "mermaid" ? source : spec) {
        if (index > markdownStart) {
          segments.push({
            kind: "markdown",
            text: lines.slice(markdownStart, index).join("\n"),
          });
        }
        segments.push(
          kind === "mermaid"
            ? { kind: "mermaid", source }
            : kind === "chart"
              ? { kind: "chart", source, spec: spec as ChartSpec }
              : { kind: "ui", source, spec: spec as UiSpec },
        );
        index = closed ? closing + 1 : lines.length;
        markdownStart = index;
        continue;
      }
    }
    index = closed ? closing + 1 : lines.length;
  }
  if (markdownStart < lines.length) {
    segments.push({ kind: "markdown", text: lines.slice(markdownStart).join("\n") });
  }
  if (segments.length === 0) return [{ kind: "markdown", text }];
  return segments;
}

/// The copy shown on the "Show code" view for a rich block. Keeping the exact
/// source means a model or user can copy a valid spec straight back out.
export function richBlockCodeLabel(kind: RichBlockKind): string {
  return kind;
}
