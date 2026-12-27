import { useEffect, useId, useMemo, useRef, useState } from "react";
import { renderMarkdown } from "./markdown";
import { sanitizeHtml } from "./sanitize";

export const COLLAPSED_ROWS = 24;
const COLLAPSED_HEIGHT_PX = 480;
const LONG_TEXT_CHARS = 2000;

export function shouldStartCollapsed(text: string, role: string) {
  if (role === "user" || role === "reasoning") return false;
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
  const [overflowing, setOverflowing] = useState(
    () => role !== "reasoning" && shouldStartCollapsed(text, role),
  );
  const [expanded, setExpanded] = useState(live);
  const generatedControls = useRef<WeakSet<Element>>(new WeakSet());
  const generatedWrappers = useRef<WeakSet<Element>>(new WeakSet());

  useEffect(() => {
    const element = bodyRef.current;
    if (!element) return;
    const check = () =>
      setOverflowing(role !== "reasoning" && element.scrollHeight > COLLAPSED_HEIGHT_PX + 1);
    check();
    const observer = new ResizeObserver(check);
    observer.observe(element);
    return () => observer.disconnect();
  }, [role, text]);

  const collapsed = overflowing && !expanded;
  const html = useMemo(
    () => (live ? "" : renderMarkdown(text, sanitize)),
    [live, sanitize, text],
  );

  useEffect(() => {
    const element = bodyRef.current;
    if (!element) return;
    const controls = generatedControls.current;
    const wrappers = generatedWrappers.current;
    for (const code of Array.from(element.querySelectorAll("pre > code"))) {
      const pre = code.parentElement;
      if (!pre) continue;
      const parent = pre.parentElement;
      if (parent?.classList.contains("code-block") && wrappers.has(parent)) continue;
      const language =
        Array.from(code.classList)
          .find((name) => name.startsWith("language-"))
          ?.slice("language-".length) || "text";
      const wrapper = document.createElement("div");
      wrapper.className = "code-block";
      wrappers.add(wrapper);
      const header = document.createElement("div");
      header.className = "code-block__header";
      const label = document.createElement("span");
      label.className = "code-block__language";
      label.textContent = language;
      const copy = document.createElement("span");
      copy.className = "code-block__copy";
      copy.dataset.copyCode = "";
      copy.setAttribute("role", "button");
      copy.setAttribute("tabindex", "0");
      copy.setAttribute("aria-live", "polite");
      copy.setAttribute("aria-label", `Copy ${language} code`);
      copy.textContent = "Copy";
      controls.add(copy);
      header.append(label, copy);
      pre.before(wrapper);
      wrapper.append(header, pre);
    }
    const copy = (target: EventTarget | null) => {
      const trigger = (target as HTMLElement | null)?.closest?.(".code-block__copy");
      if (!trigger || !controls.has(trigger)) return;
      const code = trigger.closest(".code-block")?.querySelector("code")?.textContent ?? "";
      if (!code) return;
      const restore = () => {
        window.setTimeout(() => {
          trigger.textContent = "Copy";
        }, 1500);
      };
      if (!navigator.clipboard) {
        trigger.textContent = "Copy unavailable";
        restore();
        return;
      }
      void navigator.clipboard.writeText(code).then(
        () => {
          trigger.textContent = "Copied";
          restore();
        },
        () => {
          trigger.textContent = "Copy failed";
          restore();
        },
      );
    };
    const onClick = (event: MouseEvent) => copy(event.target);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      const trigger = (event.target as HTMLElement | null)?.closest?.(".code-block__copy");
      if (!trigger || !controls.has(trigger)) return;
      event.preventDefault();
      copy(trigger);
    };
    element.addEventListener("click", onClick);
    element.addEventListener("keydown", onKeyDown);
    return () => {
      element.removeEventListener("click", onClick);
      element.removeEventListener("keydown", onKeyDown);
    };
  }, [html]);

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
