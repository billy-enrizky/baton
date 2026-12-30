import { useLayoutEffect, useMemo, useRef } from "react";
import { diagramContentSize, type DiagramViewerSize } from "./diagramViewerModel";
import { MediaViewer } from "./MediaViewer";

export type DiagramViewerProps = {
  svg: SVGSVGElement;
  fallbackSize?: DiagramViewerSize | null;
  type?: string | null;
  onClose: () => void;
};

/// Full-window viewer for a rendered Mermaid diagram.
export function DiagramViewer({
  svg,
  fallbackSize = null,
  type = null,
  onClose,
}: DiagramViewerProps) {
  const diagramRef = useRef<HTMLDivElement>(null);
  const title = type ? `${type} diagram` : "Mermaid diagram";
  const content = useMemo(() => diagramContentSize(svg, fallbackSize), [svg, fallbackSize]);

  useLayoutEffect(() => {
    const holder = diagramRef.current;
    if (!holder) return;
    const clone = svg.cloneNode(true) as SVGSVGElement;
    clone.style.maxWidth = "none";
    clone.style.width = "100%";
    clone.style.height = "100%";
    clone.setAttribute("preserveAspectRatio", "xMidYMid meet");
    holder.replaceChildren(clone);
    return () => {
      holder.replaceChildren();
    };
  }, [svg]);

  return (
    <MediaViewer
      kind="diagram"
      title={title}
      ariaLabel={`${title} viewer`}
      closeLabel="Close diagram viewer"
      contentSize={content}
      onClose={onClose}
    >
      <div
        ref={diagramRef}
        className="media-viewer__content rich-block--mermaid"
        data-diagram-content
      />
    </MediaViewer>
  );
}
