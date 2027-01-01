import { useEffect, useMemo, useRef, useState } from "react";
import type { MouseEvent as ReactMouseEvent } from "react";
import {
  ArrowLeftIcon,
  CheckIcon,
  CodeIcon,
  CopyIcon,
  EnterFullScreenIcon,
  EyeOpenIcon,
  Pencil1Icon,
  ReloadIcon,
  TableIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import type { FilePreview } from "./catalog";
import type { FileEditorView } from "./fileEdit";
import {
  buildFileViewHtml,
  fileLineCount,
  formatFileSize,
  isMarkdownPath,
  languageForPath,
} from "./fileView";
import {
  isDelimitedPath,
  parseDelimitedFile,
  type DelimitedPreview,
} from "./delimitedPreview";
import { ImageViewer } from "./ImageViewer";
import { isNotebookPath, parseNotebookPreview } from "./notebookPreview";
import { renderMarkdown } from "./markdown";
import { typesetMathInElement } from "./mathTypeset";
import { sanitizeHtml } from "./sanitize";
import { BusyLabel, LoadingLine, Spinner } from "./Spinner";

type FileViewerProps = {
  preview: FilePreview;
  busy?: boolean;
  editor: FileEditorView;
  onClose: () => void;
  onReload: () => void;
  onEdit: () => void;
  onDraftChange: (draft: string) => void;
  onCancelEdit: () => void;
  onSave: () => void;
  onPromptDelete: () => void;
  onCancelDelete: () => void;
  onConfirmDelete: () => void;
};

function tableNotice(
  preview: FilePreview,
  parsed: DelimitedPreview | null,
  formatted: boolean,
): string | null {
  if (preview.kind === "pdf") {
    if (preview.truncated && !preview.data_url) {
      const size = preview.bytes !== undefined ? ` This file is ${formatFileSize(preview.bytes)}.` : "";
      return `Preview limited to 512 KB.${size}`;
    }
    return null;
  }
  if (preview.kind === "image") {
    if (preview.truncated && !preview.data_url) {
      const dimensions =
        preview.width !== undefined && preview.height !== undefined
          ? ` This image is ${preview.width} × ${preview.height}`
          : "";
      const size = preview.bytes !== undefined ? `, ${formatFileSize(preview.bytes)}.` : ".";
      if (dimensions) return `Preview limited to 512 KB or 64 million pixels.${dimensions}${size}`;
      if (preview.bytes !== undefined) {
        return `Preview limited to 512 KB or 64 million pixels. This file is ${formatFileSize(preview.bytes)}.`;
      }
      return "Preview limited to 512 KB or 64 million pixels.";
    }
    return null;
  }
  if (parsed && formatted) {
    if (preview.truncated && parsed.truncated) {
      return "Showing the first 256 KiB, up to 100 rows and 30 columns.";
    }
    if (preview.truncated) return "Showing the first 256 KiB. The rest of this file is not shown.";
    if (parsed.truncated) {
      return "Showing up to 100 rows, 30 columns, and 2,000 characters per cell.";
    }
    return null;
  }
  if (preview.truncated) return "Showing the first 256 KiB. The rest of this file is not shown.";
  return null;
}

export function FileViewer({
  preview,
  busy = false,
  editor,
  onClose,
  onReload,
  onEdit,
  onDraftChange,
  onCancelEdit,
  onSave,
  onPromptDelete,
  onCancelDelete,
  onConfirmDelete,
}: FileViewerProps) {
  const image = preview.kind === "image";
  const pdf = preview.kind === "pdf";
  const text = editor.editing ? editor.draft : preview.text ?? "";
  const markdown = !image && !pdf && isMarkdownPath(preview.path);
  const table = !image && !pdf && isDelimitedPath(preview.path);
  const notebook = !image && !pdf && isNotebookPath(preview.path);
  const deleteFlow =
    editor.confirmingDelete || editor.deleting || editor.deleteError;
  const [wrap, setWrap] = useState(false);
  const [formatted, setFormatted] = useState(table || notebook);
  const [copied, setCopied] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [loadedSrc, setLoadedSrc] = useState<string | null>(null);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const [imageGeneration, setImageGeneration] = useState(0);
  const copyTimer = useRef<number | null>(null);
  const markdownRef = useRef<HTMLDivElement>(null);
  const imageReturnFocus = useRef<HTMLButtonElement | null>(null);
  const lineCount = image ? 0 : fileLineCount(text);
  const tablePreview = useMemo(
    () => (table ? parseDelimitedFile(preview.path, text) : null),
    [table, preview.path, text],
  );
  const notebookPreview = useMemo(
    () => (notebook ? parseNotebookPreview(text) : null),
    [notebook, text],
  );
  const imageSrc = image && preview.data_url ? preview.data_url : null;
  const imageFailed = imageSrc !== null && failedSrc === imageSrc;
  const imageLoading = imageSrc !== null && loadedSrc !== imageSrc && !imageFailed;
  const dimensions =
    preview.width !== undefined && preview.height !== undefined
      ? `${preview.width} × ${preview.height}`
      : null;
  const meta = image
    ? dimensions ?? (preview.bytes !== undefined ? formatFileSize(preview.bytes) : "")
    : pdf
      ? preview.bytes !== undefined
        ? formatFileSize(preview.bytes)
        : "PDF"
      : notebookPreview
        ? `${notebookPreview.cells.length} ${notebookPreview.cells.length === 1 ? "cell" : "cells"}`
        : table && tablePreview
          ? `${tablePreview.rowCount} ${tablePreview.rowCount === 1 ? "row" : "rows"}`
          : `${lineCount} ${lineCount === 1 ? "line" : "lines"}`;
  const notebookFormatted = notebook && notebookPreview !== null && formatted;
  const notice =
    notebookPreview && formatted
      ? notebookPreview.truncated && notebookPreview.partial
        ? "Showing the first 100 cells from the first 256 KiB of this notebook."
        : notebookPreview.truncated
          ? "Showing the first 100 cells."
          : notebookPreview.partial
            ? "Showing the cells that fit in the first 256 KiB of this notebook."
            : null
      : tableNotice(preview, tablePreview, formatted);
  const html = useMemo(
    () =>
      image || pdf
        ? ""
        : sanitizeHtml(buildFileViewHtml(text, languageForPath(preview.path))),
    [image, pdf, text, preview.path],
  );
  const markdownHtml = useMemo(
    () => (markdown && formatted ? renderMarkdown(text, sanitizeHtml) : ""),
    [markdown, formatted, text],
  );

  useEffect(() => {
    if (!markdown || !formatted) return;
    void typesetMathInElement(markdownRef.current);
  }, [markdown, markdownHtml, formatted]);

  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  async function copyContents() {
    if (!preview.text || !navigator.clipboard) return;
    try {
      await navigator.clipboard.writeText(preview.text);
      setCopied(true);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setCopied(false);
    }
  }

  function reload() {
    if (imageFailed) {
      setFailedSrc(null);
      setLoadedSrc(null);
      setImageGeneration((current) => current + 1);
    }
    onReload();
  }

  function openImageViewer(event: ReactMouseEvent<HTMLButtonElement>) {
    imageReturnFocus.current = event.currentTarget;
    setExpanded(true);
  }

  function closeImageViewer() {
    setExpanded(false);
    imageReturnFocus.current?.focus({ preventScroll: true });
  }

  const showWrap = !(formatted && (markdown || table || notebookFormatted));
  const showCopy = !image && !pdf && preview.text !== undefined;

  return (
    <div className="file-viewer" data-file-preview data-file-path={preview.path}>
      <div className="file-viewer__header">
        {editor.editing ? null : (
          <button
            type="button"
            className="file-viewer__button"
            data-action="file-preview-close"
            aria-label="Close file preview"
            title="Back to files"
            disabled={editor.busy}
            onClick={onClose}
          >
            <ArrowLeftIcon aria-hidden width={14} height={14} />
          </button>
        )}
        <span className="file-viewer__path" title={preview.path}>
          {preview.path}
        </span>
        <span className="file-viewer__meta" data-file-meta>
          {meta}
        </span>
        {editor.editing ? (
          <>
            <button
              type="button"
              className="file-viewer__button file-viewer__button--text"
              data-action="file-edit-cancel"
              onClick={onCancelEdit}
              disabled={editor.saving}
            >
              Cancel
            </button>
            <button
              type="button"
              className="file-viewer__save"
              data-action="file-edit-save"
              onClick={onSave}
              disabled={editor.saving}
              aria-busy={editor.saving || undefined}
            >
              {editor.saving ? <BusyLabel>Saving...</BusyLabel> : "Save"}
            </button>
          </>
        ) : (
          <>
            {!deleteFlow && markdown ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-markdown-toggle"
                aria-label={formatted ? "View Markdown source" : "Preview Markdown"}
                aria-pressed={formatted}
                title={formatted ? "View Markdown source" : "Preview Markdown"}
                onClick={() => setFormatted((current) => !current)}
              >
                {formatted ? (
                  <CodeIcon aria-hidden width={14} height={14} />
                ) : (
                  <EyeOpenIcon aria-hidden width={14} height={14} />
                )}
              </button>
            ) : null}
            {!deleteFlow && table ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-table-toggle"
                aria-label={formatted ? "View raw source" : "Preview table"}
                aria-pressed={formatted}
                title={formatted ? "View raw source" : "Preview table"}
                onClick={() => setFormatted((current) => !current)}
              >
                {formatted ? (
                  <CodeIcon aria-hidden width={14} height={14} />
                ) : (
                  <TableIcon aria-hidden width={14} height={14} />
                )}
              </button>
            ) : null}
            {!deleteFlow && notebook && notebookPreview ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-notebook-toggle"
                aria-label={formatted ? "View notebook source" : "Preview notebook"}
                aria-pressed={formatted}
                title={formatted ? "View notebook source" : "Preview notebook"}
                onClick={() => setFormatted((current) => !current)}
              >
                {formatted ? (
                  <CodeIcon aria-hidden width={14} height={14} />
                ) : (
                  <EyeOpenIcon aria-hidden width={14} height={14} />
                )}
              </button>
            ) : null}
            {!deleteFlow && imageSrc && !imageFailed ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-image-expand"
                aria-label="Open full-window image viewer"
                title="Open full-window image viewer"
                disabled={busy || editor.busy}
                onClick={openImageViewer}
              >
                <EnterFullScreenIcon aria-hidden width={14} height={14} />
              </button>
            ) : null}
            {!deleteFlow && showWrap ? (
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
            ) : null}
            {!deleteFlow && showCopy ? (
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
            ) : null}
            {!deleteFlow && editor.editable ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-edit"
                aria-label="Edit file"
                title="Edit file"
                disabled={busy || editor.busy}
                onClick={onEdit}
              >
                <Pencil1Icon aria-hidden width={14} height={14} />
              </button>
            ) : null}
            {!deleteFlow && editor.deletable ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-delete"
                aria-label="Delete file"
                title="Delete file"
                disabled={busy || editor.busy}
                onClick={onPromptDelete}
              >
                <TrashIcon aria-hidden width={14} height={14} />
              </button>
            ) : null}
            {!deleteFlow ? (
              <button
                type="button"
                className="file-viewer__button"
                data-action="file-reload"
                aria-label="Reload file"
                title="Reload file"
                disabled={busy || editor.busy}
                aria-busy={busy || undefined}
                onClick={reload}
              >
                {busy ? <Spinner /> : <ReloadIcon aria-hidden width={14} height={14} />}
              </button>
            ) : null}
          </>
        )}
      </div>
      {deleteFlow ? (
        <div className="file-viewer__confirm" role="group" aria-label="Delete file">
          <span className="file-viewer__confirm-text">Delete this file?</span>
          <button
            type="button"
            className="file-viewer__cancel"
            data-action="file-delete-cancel"
            onClick={onCancelDelete}
            disabled={editor.deleting}
          >
            Cancel
          </button>
          <button
            type="button"
            className="file-viewer__danger"
            data-action="file-delete-confirm"
            onClick={onConfirmDelete}
            disabled={editor.deleting}
            aria-busy={editor.deleting || undefined}
          >
            {editor.deleting ? <BusyLabel>Deleting...</BusyLabel> : "Delete"}
          </button>
          {editor.deleteError && editor.error ? (
            <p className="file-viewer__error" role="alert" data-file-delete-error>
              {editor.error}
            </p>
          ) : null}
        </div>
      ) : null}
      {editor.saveError && editor.error ? (
        <div className="file-viewer__error" role="alert" data-file-edit-error>
          <span>{editor.error}</span>
          <button
            type="button"
            className="file-viewer__cancel"
            data-action="file-edit-reload"
            onClick={onReload}
            disabled={busy}
          >
            Reload file
          </button>
        </div>
      ) : null}
      {notice && !editor.editing ? (
        <p className="file-viewer__notice" role="note" data-file-notice>
          {notice}
        </p>
      ) : null}
      {editor.editing ? (
        <textarea
          className="file-viewer__editor"
          data-file-editor
          aria-label={`Edit ${preview.path}`}
          value={editor.draft}
          spellCheck={false}
          disabled={editor.saving}
          onChange={(event) => onDraftChange(event.target.value)}
          autoFocus
        />
      ) : image ? (
        imageSrc ? (
          imageFailed ? (
            <p className="file-viewer__state" role="status">
              Couldn't load this image.
            </p>
          ) : (
            <div className="file-viewer__image-stage" data-file-image>
              <button
                type="button"
                className="file-viewer__image-button"
                data-action="file-image-open"
                aria-label="Open full-window image viewer"
                title="Open full-window image viewer"
                disabled={busy}
                onClick={openImageViewer}
              >
                <img
                  key={`${imageSrc}:${imageGeneration}`}
                  className={
                    imageLoading
                      ? "file-viewer__image file-viewer__image--loading"
                      : "file-viewer__image"
                  }
                  src={imageSrc}
                  alt={preview.path}
                  width={preview.width}
                  height={preview.height}
                  draggable={false}
                  onLoad={() => setLoadedSrc(imageSrc)}
                  onError={() => setFailedSrc(imageSrc)}
                />
              </button>
              {imageLoading ? (
                <LoadingLine className="file-viewer__image-loading">
                  Loading image...
                </LoadingLine>
              ) : null}
            </div>
          )
        ) : (
          <p className="file-viewer__state" role="status">
            No preview available.
          </p>
        )
      ) : pdf ? (
        preview.data_url ? (
          <iframe
            className="file-viewer__pdf"
            data-file-pdf
            src={preview.data_url}
            title={preview.path}
            onLoad={(event) => {
              event.currentTarget.dataset.filePdfLoaded = "true";
            }}
          />
        ) : (
          <p className="file-viewer__state" role="status">
            No preview available.
          </p>
        )
      ) : notebookFormatted ? (
        <div className="file-viewer__notebook" data-file-notebook>
          {notebookPreview.cells.length === 0 ? (
            <p className="file-viewer__state" role="status">
              This notebook has no cells.
            </p>
          ) : (
            notebookPreview.cells.map((cell, index) => (
              <section
                key={index}
                className="notebook-cell"
                data-notebook-cell={cell.kind}
              >
                <header className="notebook-cell__head">
                  <span className="notebook-cell__kind">
                    {cell.kind === "code"
                      ? notebookPreview.language ?? "code"
                      : cell.kind}
                  </span>
                  {cell.kind === "code" ? (
                    <span className="notebook-cell__index">
                      {cell.executionCount === null ? "In [ ]" : `In [${cell.executionCount}]`}
                    </span>
                  ) : null}
                </header>
                {cell.kind === "markdown" ? (
                  <div
                    className="notebook-cell__markdown message-body__markdown"
                    dangerouslySetInnerHTML={{
                      __html: renderMarkdown(cell.source, sanitizeHtml),
                    }}
                  />
                ) : (
                  <div
                    className="notebook-cell__code file-viewer__lines"
                    dangerouslySetInnerHTML={{
                      __html: buildFileViewHtml(cell.source, notebookPreview.language),
                    }}
                  />
                )}
                {cell.outputs.length > 0 ? (
                  <div className="notebook-cell__outputs">
                    {cell.outputs.map((output, outputIndex) =>
                      output.kind === "image" ? (
                        <img
                          key={outputIndex}
                          className="notebook-cell__image"
                          data-notebook-output="image"
                          src={output.dataUrl}
                          alt={`${preview.path} output ${outputIndex + 1}`}
                        />
                      ) : (
                        <pre
                          key={outputIndex}
                          className={
                            output.kind === "error"
                              ? "notebook-cell__output notebook-cell__output--error"
                              : "notebook-cell__output"
                          }
                          data-notebook-output={output.kind}
                        >
                          {output.text}
                        </pre>
                      ),
                    )}
                  </div>
                ) : null}
              </section>
            ))
          )}
        </div>
      ) : markdown && formatted ? (
        <div
          ref={markdownRef}
          className="file-viewer__markdown message-body__markdown"
          data-file-markdown
          dangerouslySetInnerHTML={{ __html: markdownHtml }}
        />
      ) : table && formatted && tablePreview ? (
        tablePreview.rows.length === 0 ? (
          <p className="file-viewer__state" role="status">
            This file has no rows.
          </p>
        ) : (
          <div
            className="file-viewer__table-wrap"
            data-file-table
            data-delimiter={tablePreview.delimiter}
          >
            <table className="file-viewer__table" aria-label={preview.path}>
              <thead>
                <tr>
                  <th scope="col" className="file-viewer__table-num">
                    #
                  </th>
                  {Array.from({ length: tablePreview.columnCount }, (_, column) => {
                    const label = tablePreview.rows[0]?.[column];
                    return (
                      <th key={column} scope="col">
                        {label !== undefined && label !== ""
                          ? label
                          : `Column ${column + 1}`}
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody>
                {tablePreview.rows.slice(1).map((row, rowIndex) => (
                  <tr key={rowIndex} data-file-row={rowIndex + 1}>
                    <th scope="row" className="file-viewer__table-num">
                      {rowIndex + 1}
                    </th>
                    {Array.from({ length: tablePreview.columnCount }, (_, column) => (
                      <td key={column} data-file-cell>
                        {row[column] ?? ""}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )
      ) : (
        <div
          className={`file-viewer__lines${wrap ? " file-viewer__lines--wrap" : ""}`}
          data-file-lines
          dangerouslySetInnerHTML={{ __html: html }}
        />
      )}
      {expanded && imageSrc && !imageFailed ? (
        <ImageViewer
          path={preview.path}
          src={imageSrc}
          width={preview.width ?? 1}
          height={preview.height ?? 1}
          onClose={closeImageViewer}
        />
      ) : null}
    </div>
  );
}
