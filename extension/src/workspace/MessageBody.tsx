import { useEffect, useId, useMemo, useRef, useState } from "react";
import { renderMarkdown } from "./markdown";
import { sanitizeHtml } from "./sanitize";

export const COLLAPSED_ROWS = 12;
const COLLAPSED_HEIGHT_PX = 320;
const LONG_TEXT_CHARS = 2000;

export function shouldStartCollapsed(text: string, role: string) {
  if (role === "user") return false;
  if (text.length > LONG_TEXT_CHARS) return true;
  let rows = 0;
  for (const line of text.split("\n")) {
    rows += Math.max(1, Math.ceil(line.length / 80));
    if (rows > COLLAPSED_ROWS) return true;
  }
  return false;
}

type MessageBodyProps = {
  text: string;
  role: string;
  live?: boolean;
  sanitize?: (html: string) => string;
};

export function MessageBody({
  text,
  role,
  live = false,
  sanitize = sanitizeHtml,
}: MessageBodyProps) {
  const id = useId();
  const bodyRef = useRef<HTMLDivElement>(null);
  const [overflowing, setOverflowing] = useState(() => shouldStartCollapsed(text, role));
  const [expanded, setExpanded] = useState(live);

  useEffect(() => {
    const element = bodyRef.current;
    if (!element) return;
    const check = () => setOverflowing(element.scrollHeight > COLLAPSED_HEIGHT_PX + 1);
    check();
    const observer = new ResizeObserver(check);
    observer.observe(element);
    return () => observer.disconnect();
  }, [text]);

  const collapsed = overflowing && !expanded;
  const html = useMemo(
    () => (live ? "" : renderMarkdown(text, sanitize)),
    [live, sanitize, text],
  );

  return (
    <div className="message-body">
      <div
        id={id}
        ref={bodyRef}
        className="message-body__content"
        data-collapsed={collapsed ? "true" : undefined}
      >
        {live ? (
          <pre className="message-body__text">{text}</pre>
        ) : (
          <div className="message-body__markdown" dangerouslySetInnerHTML={{ __html: html }} />
        )}
      </div>
      {overflowing ? (
        <button
          type="button"
          className="message-body__toggle"
          aria-expanded={expanded}
          aria-controls={id}
          onClick={() => setExpanded((current) => !current)}
        >
          {expanded ? "Show less" : "Show more"}
        </button>
      ) : null}
    </div>
  );
}
