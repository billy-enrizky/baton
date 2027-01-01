import { fileExtension } from "./fileView";

export type NotebookCellKind = "markdown" | "code" | "raw";

export type NotebookOutput =
  | { kind: "text"; text: string }
  | { kind: "image"; dataUrl: string }
  | { kind: "error"; text: string };

export type NotebookCell = {
  kind: NotebookCellKind;
  source: string;
  outputs: NotebookOutput[];
  executionCount: number | null;
};

export type NotebookPreviewModel = {
  cells: NotebookCell[];
  language: string | null;
  truncated: boolean;
  partial: boolean;
};

export const NOTEBOOK_CELL_LIMIT = 100;
const NOTEBOOK_OUTPUT_LIMIT = 12;
const NOTEBOOK_OUTPUT_CHARS = 8_000;
const NOTEBOOK_IMAGE_CHARS = 400_000;
const NOTEBOOK_IMAGE_PIXELS = 64 * 1024 * 1024;

export function isNotebookPath(path: string) {
  return fileExtension(path) === "ipynb";
}

function sourceText(value: unknown): string {
  if (typeof value === "string") return value;
  if (!Array.isArray(value)) return "";
  return value.filter((line): line is string => typeof line === "string").join("");
}

function clip(text: string, limit: number) {
  if (text.length <= limit) return text;
  return `${text.slice(0, limit)}\n... (${text.length - limit} more characters)`;
}

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function notebookLanguage(metadata: Record<string, unknown> | null) {
  const info = record(metadata?.language_info);
  if (typeof info?.name === "string" && info.name) return info.name;
  const spec = record(metadata?.kernelspec);
  if (typeof spec?.language === "string" && spec.language) return spec.language;
  return null;
}

function readUint32(bytes: string, offset: number) {
  return (
    ((bytes.charCodeAt(offset) << 24) |
      (bytes.charCodeAt(offset + 1) << 16) |
      (bytes.charCodeAt(offset + 2) << 8) |
      bytes.charCodeAt(offset + 3)) >>>
    0
  );
}

function pngPixels(base64: string) {
  if (base64.length < 32) return null;
  let header: string;
  try {
    header = atob(base64.slice(0, 32));
  } catch {
    return null;
  }
  if (!header.startsWith("\x89PNG\r\n\x1a\n") || header.slice(12, 16) !== "IHDR") {
    return null;
  }
  const width = readUint32(header, 16);
  const height = readUint32(header, 20);
  if (width === 0 || height === 0) return null;
  return width * height <= NOTEBOOK_IMAGE_PIXELS ? width * height : null;
}

function cellOutputs(cell: Record<string, unknown>): NotebookOutput[] {
  if (!Array.isArray(cell.outputs)) return [];
  const outputs: NotebookOutput[] = [];
  for (const raw of cell.outputs) {
    if (outputs.length >= NOTEBOOK_OUTPUT_LIMIT) break;
    const output = record(raw);
    if (!output) continue;
    if (output.output_type === "stream") {
      const text = sourceText(output.text);
      if (text) outputs.push({ kind: "text", text: clip(text, NOTEBOOK_OUTPUT_CHARS) });
      continue;
    }
    if (output.output_type === "error") {
      const traceback = Array.isArray(output.traceback)
        ? output.traceback.filter((line): line is string => typeof line === "string").join("\n")
        : "";
      const name = typeof output.ename === "string" ? output.ename : "Error";
      const value = typeof output.evalue === "string" ? output.evalue : "";
      const text = traceback || `${name}: ${value}`;
      outputs.push({ kind: "error", text: clip(text, NOTEBOOK_OUTPUT_CHARS) });
      continue;
    }
    if (output.output_type === "execute_result" || output.output_type === "display_data") {
      const data = record(output.data);
      if (!data) continue;
      const text = sourceText(data["text/plain"]);
      if (text) outputs.push({ kind: "text", text: clip(text, NOTEBOOK_OUTPUT_CHARS) });
      const png = sourceText(data["image/png"]).replace(/\s+/g, "");
      if (png && png.length <= NOTEBOOK_IMAGE_CHARS && pngPixels(png) !== null) {
        outputs.push({ kind: "image", dataUrl: `data:image/png;base64,${png}` });
      }
    }
  }
  return outputs;
}

function cellKind(value: unknown): NotebookCellKind {
  return value === "markdown" ? "markdown" : value === "code" ? "code" : "raw";
}

function notebookCell(cell: Record<string, unknown>): NotebookCell {
  const kind = cellKind(cell.cell_type);
  return {
    kind,
    source: sourceText(cell.source),
    outputs: kind === "code" ? cellOutputs(cell) : [],
    executionCount:
      kind === "code" && typeof cell.execution_count === "number" ? cell.execution_count : null,
  };
}

function parseWholeNotebook(root: Record<string, unknown>): NotebookPreviewModel | null {
  if (!Array.isArray(root.cells)) return null;
  const cells: NotebookCell[] = [];
  let truncated = false;
  for (const raw of root.cells) {
    if (cells.length >= NOTEBOOK_CELL_LIMIT) {
      truncated = true;
      break;
    }
    const cell = record(raw);
    if (cell) cells.push(notebookCell(cell));
  }
  return {
    cells,
    language: notebookLanguage(record(root.metadata)),
    truncated,
    partial: false,
  };
}

function matchingBrace(text: string, start: number) {
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let index = start; index < text.length; index += 1) {
    const char = text[index];
    if (inString) {
      if (escaped) escaped = false;
      else if (char === "\\") escaped = true;
      else if (char === '"') inString = false;
      continue;
    }
    if (char === '"') {
      inString = true;
      continue;
    }
    if (char === "{") depth += 1;
    else if (char === "}") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

type PrefixScan = { cells: NotebookCell[]; truncated: boolean; stopped: boolean };

function prefixCells(text: string, start: number): PrefixScan {
  const cells: NotebookCell[] = [];
  let index = start;
  while (index < text.length) {
    const char = text[index];
    if (char === " " || char === "\n" || char === "\r" || char === "\t" || char === ",") {
      index += 1;
      continue;
    }
    if (char !== "{") return { cells, truncated: false, stopped: false };
    if (cells.length >= NOTEBOOK_CELL_LIMIT) {
      return { cells, truncated: true, stopped: true };
    }
    const end = matchingBrace(text, index);
    if (end === -1) return { cells, truncated: false, stopped: true };
    let parsed: unknown;
    try {
      parsed = JSON.parse(text.slice(index, end + 1));
    } catch {
      return { cells, truncated: false, stopped: true };
    }
    const cell = record(parsed);
    if (cell) cells.push(notebookCell(cell));
    index = end + 1;
  }
  return { cells, truncated: false, stopped: false };
}

function prefixLanguage(text: string) {
  const info = /"language_info"\s*:\s*\{[^{}]*"name"\s*:\s*"([^"]+)"/.exec(text);
  if (info?.[1]) return info[1];
  const spec = /"kernelspec"\s*:\s*\{[^{}]*"language"\s*:\s*"([^"]+)"/.exec(text);
  if (spec?.[1]) return spec[1];
  return null;
}

function parseNotebookPrefix(text: string): NotebookPreviewModel | null {
  let inString = false;
  let escaped = false;
  let stringStart = 0;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index];
    if (inString) {
      if (escaped) escaped = false;
      else if (char === "\\") escaped = true;
      else if (char === '"') {
        inString = false;
        if (text.slice(stringStart, index) !== "cells") continue;
        let cursor = index + 1;
        while (cursor < text.length && " \n\r\t".includes(text[cursor] ?? "")) cursor += 1;
        if (text[cursor] !== ":") continue;
        cursor += 1;
        while (cursor < text.length && " \n\r\t".includes(text[cursor] ?? "")) cursor += 1;
        if (text[cursor] !== "[") continue;
        const scan = prefixCells(text, cursor + 1);
        if (scan.cells.length > 0) {
          return {
            cells: scan.cells,
            language: prefixLanguage(text),
            truncated: scan.truncated,
            partial: true,
          };
        }
        if (scan.stopped) return null;
      }
      continue;
    }
    if (char === '"') {
      inString = true;
      stringStart = index + 1;
    }
  }
  return null;
}

export function parseNotebookPreview(text: string): NotebookPreviewModel | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return parseNotebookPrefix(text);
  }
  const root = record(parsed);
  if (!root) return null;
  return parseWholeNotebook(root);
}
