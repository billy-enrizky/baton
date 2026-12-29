import { useEffect, useId, useMemo, useRef, useState } from "react";
import { renderMarkdown } from "./markdown";
import { MathViewer } from "./MathViewer";
import { typesetMathInElement } from "./mathTypeset";
import { RichBlock } from "./RichBlock";
import { splitRichBlocks } from "./richBlocks";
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
  onUsePrompt?: (prompt: string) => void;
  onOpenUrl?: (url: string) => unknown;
};

type RenderedSegment =
  | { kind: "markdown"; html: string }
  | Exclude<ReturnType<typeof splitRichBlocks>[number], { kind: "markdown" }>;

export function MessageBody({
  text,
  role,
  live = false,
  sanitize = sanitizeHtml,
  onUsePrompt,
  onOpenUrl,
}: MessageBodyProps) {
  const id = useId();
  const bodyRef = useRef<HTMLDivElement>(null);
  const [overflowing, setOverflowing] = useState(
    () => role !== "reasoning" && shouldStartCollapsed(text, role),
  );
  const [expanded, setExpanded] = useState(live);
  const [mathViewer, setMathViewer] = useState<{ content: HTMLElement; label: string } | null>(
    null,
  );
  const mathReturnFocus = useRef<HTMLElement | null>(null);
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
  // Live replies render with the same Markdown and rich-block path as
  // settled ones, so controls inside a streamed `ui` or `chart` block stay
  // interactive and keep their state across chunks. A trailing fence that is
  // still streaming stays a plain code block until its JSON parses.
  const rendered = useMemo<RenderedSegment[]>(
    () =>
      splitRichBlocks(text).map((segment) =>
        segment.kind === "markdown"
          ? { kind: "markdown" as const, html: renderMarkdown(segment.text, sanitize) }
          : segment,
      ),
    [sanitize, text],
  );

  useEffect(() => {
    void typesetMathInElement(bodyRef.current).then(() => {
      const element = bodyRef.current;
      if (!element) return;
      for (const span of Array.from(
        element.querySelectorAll<HTMLElement>(".md-math--display[data-math-typeset='true']"),
      )) {
        if (span.dataset.mathExpandReady === "true") continue;
        span.dataset.mathExpandReady = "true";
        const trigger = document.createElement("button");
        trigger.type = "button";
        trigger.className = "md-math__expand";
        trigger.dataset.action = "expand-math";
        trigger.setAttribute("aria-label", "Expand equation");
        trigger.title = "Expand equation";
        trigger.textContent = "Expand";
        span.insertAdjacentElement("afterend", trigger);
      }
    });
  }, [rendered]);

  useEffect(() => {
    const element = bodyRef.current;
    if (!element) return;
    const controls = generatedControls.current;
    const wrappers = generatedWrappers.current;
    for (const code of Array.from(element.querySelectorAll(".message-body__prose pre > code"))) {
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
    const toggleTask = (target: EventTarget | null) => {
      const box = (target as HTMLElement | null)?.closest?.("[data-md-task]");
      if (!box || !element.contains(box)) return false;
      const next = box.getAttribute("aria-checked") !== "true";
      box.setAttribute("aria-checked", next ? "true" : "false");
      box.closest("li")?.classList.toggle("md-task--done", next);
      return true;
    };
    const openMath = (target: EventTarget | null) => {
      const trigger = (target as HTMLElement | null)?.closest?.(
        "[data-action='expand-math']",
      ) as HTMLElement | null;
      if (!trigger || !element.contains(trigger)) return false;
      const span = trigger.previousElementSibling as HTMLElement | null;
      const formula = span?.querySelector<HTMLElement>(".katex-display, .katex");
      if (!formula) return false;
      mathReturnFocus.current = trigger;
      setMathViewer({ content: formula.cloneNode(true) as HTMLElement, label: "Equation" });
      return true;
    };
    const copy = (target: EventTarget | null) => {
      if (openMath(target)) return;
      if (toggleTask(target)) return;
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
      if (toggleTask(event.target)) {
        event.preventDefault();
        return;
      }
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
  }, [rendered]);

  return (
    <div className="message-body">
      <div
        id={id}
        ref={bodyRef}
        className="message-body__content"
        data-collapsed={collapsed ? "true" : undefined}
      >
        <div
          className="message-body__markdown"
          data-streaming={live ? "true" : undefined}
        >
          {rendered.map((segment, index) =>
            segment.kind === "markdown" ? (
              <div
                key={`md:${index}`}
                className="message-body__prose"
                dangerouslySetInnerHTML={{ __html: segment.html }}
              />
            ) : (
              <RichBlock
                key={`rich:${segment.kind}:${index}`}
                segment={segment}
                onUsePrompt={onUsePrompt}
                onOpenUrl={onOpenUrl}
              />
            ),
          )}
        </div>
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
      {mathViewer ? (
        <MathViewer
          content={mathViewer.content}
          label={mathViewer.label}
          onClose={() => {
            setMathViewer(null);
            mathReturnFocus.current?.focus();
          }}
        />
      ) : null}
    </div>
  );
}
