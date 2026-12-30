import { useLayoutEffect, useRef, useState } from "react";
import { MediaViewer } from "./MediaViewer";

export type MathViewerProps = {
  content: HTMLElement;
  label?: string | null;
  onClose: () => void;
};

/// Full-window viewer for a typeset display equation. It clones the already
/// sanitized KaTeX node; the modal never re-runs KaTeX and adds no HTML.
export function MathViewer({ content, label = null, onClose }: MathViewerProps) {
  const mathRef = useRef<HTMLDivElement>(null);
  const [contentSize, setContentSize] = useState({ width: 0, height: 0 });
  const title = label?.trim() || "Equation";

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

  return (
    <MediaViewer
      kind="math"
      title={title}
      ariaLabel="Equation viewer"
      closeLabel="Close equation viewer"
      contentSize={contentSize}
      onClose={onClose}
    >
      <div ref={mathRef} className="media-viewer__content math-viewer__content" data-math-content />
    </MediaViewer>
  );
}
