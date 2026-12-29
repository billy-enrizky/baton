import { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeftIcon,
  CheckIcon,
  CodeIcon,
  CopyIcon,
  EyeOpenIcon,
  ReloadIcon,
} from "@radix-ui/react-icons";
import type { FilePreview } from "./catalog";
import {
  buildFileViewHtml,
  fileLineCount,
  isMarkdownPath,
  languageForPath,
} from "./fileView";
import { renderMarkdown } from "./markdown";
import { typesetMathInElement } from "./mathTypeset";
import { sanitizeHtml } from "./sanitize";
import { Spinner } from "./Spinner";

type FileViewerProps = {
  preview: FilePreview;
  busy?: boolean;
  onClose: () => void;
  onReload: () => void;
};

export function FileViewer({ preview, busy = false, onClose, onReload }: FileViewerProps) {
  const [wrap, setWrap] = useState(false);
  const [rendered, setRendered] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number | null>(null);
  const markdownRef = useRef<HTMLDivElement>(null);
  const lineCount = fileLineCount(preview.text);
  const markdown = isMarkdownPath(preview.path);
  const html = useMemo(
    () => sanitizeHtml(buildFileViewHtml(preview.text, languageForPath(preview.path))),
    [preview.text, preview.path],
  );
  const markdownHtml = useMemo(
    () => (markdown && rendered ? renderMarkdown(preview.text, sanitizeHtml) : ""),
    [markdown, rendered, preview.text],
  );

  useEffect(() => {
    if (!markdown || !rendered) return;
    void typesetMathInElement(markdownRef.current);
  }, [markdown, markdownHtml, rendered]);

  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  async function copyContents() {
    if (!navigator.clipboard) return;
    try {
      await navigator.clipboard.writeText(preview.text);
      setCopied(true);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setCopied(false);
    }
  }

  return (
    <div className="file-viewer" data-file-preview data-file-path={preview.path}>
      <div className="file-viewer__header">
        <button
          type="button"
          className="file-viewer__button"
          data-action="file-preview-close"
          aria-label="Close file preview"
          title="Back to files"
          onClick={onClose}
        >
          <ArrowLeftIcon aria-hidden width={14} height={14} />
        </button>
        <span className="file-viewer__path" title={preview.path}>
          {preview.path}
        </span>
        <span className="file-viewer__meta">
          {lineCount} {lineCount === 1 ? "line" : "lines"}
        </span>
        {markdown ? (
          <button
            type="button"
            className="file-viewer__button"
            data-action="file-markdown-toggle"
            aria-label={rendered ? "View Markdown source" : "Preview Markdown"}
            aria-pressed={rendered}
            title={rendered ? "View Markdown source" : "Preview Markdown"}
            onClick={() => setRendered((current) => !current)}
          >
            {rendered ? (
              <CodeIcon aria-hidden width={14} height={14} />
            ) : (
              <EyeOpenIcon aria-hidden width={14} height={14} />
            )}
          </button>
        ) : null}
        <button
          type="button"
          className="file-viewer__button file-viewer__button--text"
          data-action="file-wrap-toggle"
          aria-pressed={wrap}
          title="Toggle word wrap"
          onClick={() => setWrap((current) => !current)}
        >
          Wrap
        </button>
        <button
          type="button"
          className="file-viewer__button"
          data-action="file-copy"
          aria-label={copied ? "Copied" : "Copy file contents"}
          title={copied ? "Copied" : "Copy file contents"}
          onClick={() => void copyContents()}
        >
          {copied ? (
            <CheckIcon aria-hidden width={14} height={14} />
          ) : (
            <CopyIcon aria-hidden width={14} height={14} />
          )}
        </button>
        <button
          type="button"
          className="file-viewer__button"
          data-action="file-reload"
          aria-label="Reload file"
          title="Reload file"
          disabled={busy}
          aria-busy={busy || undefined}
          onClick={onReload}
        >
          {busy ? (
            <Spinner />
          ) : (
            <ReloadIcon aria-hidden width={14} height={14} />
          )}
        </button>
      </div>
      {preview.truncated ? (
        <p className="file-viewer__notice" role="note">
          Showing the first 256 KiB. The rest of this file is not shown.
        </p>
      ) : null}
      {markdown && rendered ? (
        <div
          ref={markdownRef}
          className="file-viewer__markdown message-body__markdown"
          data-file-markdown
          dangerouslySetInnerHTML={{ __html: markdownHtml }}
        />
      ) : (
        <div
          className={`file-viewer__lines${wrap ? " file-viewer__lines--wrap" : ""}`}
          data-file-lines
          dangerouslySetInnerHTML={{ __html: html }}
        />
      )}
    </div>
  );
}
