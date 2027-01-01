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
};

export type NotebookPreviewModel = {
  cells: NotebookCell[];
  language: string | null;
  truncated: boolean;
};

export const NOTEBOOK_CELL_LIMIT = 100;
const NOTEBOOK_OUTPUT_LIMIT = 12;
const NOTEBOOK_OUTPUT_CHARS = 8_000;
const NOTEBOOK_IMAGE_CHARS = 400_000;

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
      if (png && png.length <= NOTEBOOK_IMAGE_CHARS) {
        outputs.push({ kind: "image", dataUrl: `data:image/png;base64,${png}` });
      }
    }
  }
  return outputs;
}

export function parseNotebookPreview(text: string): NotebookPreviewModel | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  const root = record(parsed);
  if (!root || !Array.isArray(root.cells)) return null;
  const cells: NotebookCell[] = [];
  let truncated = false;
  for (const raw of root.cells) {
    if (cells.length >= NOTEBOOK_CELL_LIMIT) {
      truncated = true;
      break;
    }
    const cell = record(raw);
    if (!cell) continue;
    const kind: NotebookCellKind =
      cell.cell_type === "markdown"
        ? "markdown"
        : cell.cell_type === "code"
          ? "code"
          : "raw";
    cells.push({
      kind,
      source: sourceText(cell.source),
      outputs: kind === "code" ? cellOutputs(cell) : [],
    });
  }
  return {
    cells,
    language: notebookLanguage(record(root.metadata)),
    truncated,
  };
}
