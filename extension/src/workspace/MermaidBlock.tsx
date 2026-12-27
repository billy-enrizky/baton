import { useEffect, useId, useRef, useState } from "react";
import { CodeIcon, EyeOpenIcon } from "@radix-ui/react-icons";
import { mermaidEngine, mermaidErrorMessage, type MermaidEngine } from "./mermaidModel";

type MermaidStatus = "loading" | "ready" | "error";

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
  const canvasRef = useRef<HTMLDivElement>(null);
  const idPrefix = `baton-mermaid-${useId().replace(/[^\w-]/g, "")}`;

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
          onRender: () => {
            if (!cancelled) setStatus("ready");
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

  return (
    <figure
      className="rich-block rich-block--mermaid"
      data-rich-block="mermaid"
      data-mermaid-state={status}
    >
      <div className="rich-block__header">
        <span className="rich-block__label">Mermaid</span>
        {type ? <span className="rich-block__title">{type}</span> : null}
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
            hidden={status === "error"}
          />
          {status === "loading" ? (
            <p className="mermaid-block__status">Rendering diagram...</p>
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
  );
}
