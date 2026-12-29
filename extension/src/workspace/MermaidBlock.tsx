import { useEffect, useId, useRef, useState } from "react";
import { CodeIcon, EnterFullScreenIcon, EyeOpenIcon } from "@radix-ui/react-icons";
import { DiagramViewer } from "./DiagramViewer";
import { mermaidEngine, mermaidErrorMessage, type MermaidEngine } from "./mermaidModel";
import { Spinner } from "./Spinner";

type MermaidStatus = "loading" | "ready" | "error";

type ExpandedDiagram = {
  svg: SVGSVGElement;
  width: number;
  height: number;
  type: string | null;
};

/// A fenced Mermaid diagram. Pele draws into the canvas element; the source
/// and an error message stay one toggle away, and an invalid diagram keeps
/// its source readable instead of breaking the transcript.
export function MermaidBlock({
  source,
  engine = mermaidEngine,
}: {
  source: string;
  engine?: MermaidEngine;
}) {
  const [showCode, setShowCode] = useState(false);
  const [status, setStatus] = useState<MermaidStatus>("loading");
  const [message, setMessage] = useState<string | null>(null);
  const [type, setType] = useState<string | null>(null);
  const [size, setSize] = useState<{ width: number; height: number } | null>(null);
  const [expanded, setExpanded] = useState<ExpandedDiagram | null>(null);
  const canvasRef = useRef<HTMLDivElement>(null);
  const expandButtonRef = useRef<HTMLButtonElement>(null);
  const idPrefix = `baton-mermaid-${useId().replace(/[^\w-]/g, "")}`;

  useEffect(() => {
    setExpanded(null);
  }, [source]);

  useEffect(() => {
    if (showCode) return;
    let cancelled = false;
    let destroy: (() => void) | null = null;
    setStatus("loading");
    setMessage(null);
    canvasRef.current?.replaceChildren();
    engine.prepare(source).then(
      (prepared) => {
        if (cancelled || !canvasRef.current) return;
        canvasRef.current.replaceChildren();
        setType(prepared.type);
        destroy = prepared.mount(canvasRef.current, source, {
          idPrefix,
          onRender: (result) => {
            if (cancelled) return;
            setSize({ width: result.width, height: result.height });
            setStatus("ready");
          },
          onError: (error) => {
            if (cancelled) return;
            setMessage(error);
            setStatus("error");
          },
        });
      },
      (error: unknown) => {
        if (cancelled) return;
        setMessage(mermaidErrorMessage(error));
        setStatus("error");
      },
    );
    return () => {
      cancelled = true;
      destroy?.();
    };
  }, [engine, idPrefix, showCode, source]);

  const code = (
    <pre className="rich-block__code" data-mermaid-source="">
      <code className="language-mermaid">{source}</code>
    </pre>
  );

  function expandDiagram() {
    const svg = canvasRef.current?.querySelector("svg");
    if (!svg) return;
    setExpanded({
      svg: svg as SVGSVGElement,
      width: size?.width ?? 0,
      height: size?.height ?? 0,
      type,
    });
  }

  function closeViewer() {
    setExpanded(null);
    expandButtonRef.current?.focus({ preventScroll: true });
  }

  return (
    <>
      <figure
        className="rich-block rich-block--mermaid"
        data-rich-block="mermaid"
        data-mermaid-state={status}
      >
        <div className="rich-block__header">
          <span className="rich-block__label">Mermaid</span>
          {type ? <span className="rich-block__title">{type}</span> : null}
          {status === "ready" && !showCode ? (
            <button
              ref={expandButtonRef}
              type="button"
              className="rich-block__toggle"
              data-action="expand-mermaid"
              aria-label="Expand diagram"
              title="Expand diagram"
              onClick={expandDiagram}
            >
              <EnterFullScreenIcon aria-hidden width={12} height={12} />
              Expand
            </button>
          ) : null}
          <button
            type="button"
            className="rich-block__toggle"
            data-action="toggle-mermaid-code"
            aria-expanded={showCode}
            onClick={() => {
              if (showCode) setStatus("loading");
              setShowCode(!showCode);
            }}
          >
            {showCode ? (
              <EyeOpenIcon aria-hidden width={12} height={12} />
            ) : (
              <CodeIcon aria-hidden width={12} height={12} />
            )}
            {showCode ? "Show diagram" : "Show code"}
          </button>
        </div>
        {showCode ? (
          code
        ) : (
          <>
            <div
              ref={canvasRef}
              className="mermaid-block__canvas"
              data-mermaid-diagram=""
              data-mermaid-type={type ?? undefined}
              data-expandable={status === "ready" ? "true" : undefined}
              hidden={status === "error"}
              onClick={() => {
                if (status !== "ready") return;
                if (window.getSelection?.()?.isCollapsed === false) return;
                expandDiagram();
              }}
            />
            {status === "loading" ? (
              <p
                className="mermaid-block__status loading-line"
                role="status"
                aria-busy="true"
              >
                <Spinner />
                Rendering diagram...
              </p>
            ) : null}
            {status === "error" ? (
              <div className="mermaid-block__error" data-mermaid-error="">
                <p className="mermaid-block__error-title">Unable to render diagram: {message}</p>
                {code}
              </div>
            ) : null}
          </>
        )}
      </figure>
      {expanded ? (
        <DiagramViewer
          svg={expanded.svg}
          fallbackSize={
            expanded.width > 0 ? { width: expanded.width, height: expanded.height } : null
          }
          type={expanded.type}
          onClose={closeViewer}
        />
      ) : null}
    </>
  );
}
