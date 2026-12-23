import { useEffect, useId, useRef, useState } from "react";
import { transcriptBlocks } from "./markdown";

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
};

export function MessageBody({ text, role, live = false }: MessageBodyProps) {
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
  const blocks = transcriptBlocks(text);

  return (
    <div className="message-body">
      <div
        id={id}
        ref={bodyRef}
        className="message-body__content"
        data-collapsed={collapsed ? "true" : undefined}
      >
        {blocks.map((block, blockIndex) =>
          block.kind === "table" ? (
            <div className="message-body__table" key={blockIndex}>
              <table>
                <thead>
                  <tr>
                    {block.header.map((cell, cellIndex) => (
                      <th
                        key={cellIndex}
                        scope="col"
                        data-align={block.aligns[cellIndex] ?? undefined}
                      >
                        {cell}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {block.rows.map((row, rowIndex) => (
                    <tr key={rowIndex}>
                      {row.map((cell, cellIndex) => (
                        <td
                          key={cellIndex}
                          data-label={block.header[cellIndex] ?? ""}
                          data-align={block.aligns[cellIndex] ?? undefined}
                        >
                          {cell}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <pre className="message-body__text" key={blockIndex}>
              {block.text}
            </pre>
          ),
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
