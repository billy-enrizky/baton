import { ChartBlock } from "./ChartBlock";
import { MermaidBlock } from "./MermaidBlock";
import { RichUiBlock, type RichUiHandlers } from "./RichUiBlock";
import type { RichSegment } from "./richBlocks";

/// Dispatches a validated rich segment to its renderer. Anything that is not
/// a rich segment returns null so the caller keeps the plain Markdown path.
export function RichBlock({
  segment,
  ...handlers
}: { segment: RichSegment } & RichUiHandlers) {
  if (segment.kind === "chart") {
    return <ChartBlock spec={segment.spec} source={segment.source} />;
  }
  if (segment.kind === "ui") {
    return <RichUiBlock spec={segment.spec} source={segment.source} {...handlers} />;
  }
  if (segment.kind === "mermaid") {
    return <MermaidBlock source={segment.source} />;
  }
  return null;
}
