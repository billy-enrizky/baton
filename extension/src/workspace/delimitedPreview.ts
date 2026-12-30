import { fileExtension } from "./fileView";

export type DelimitedDelimiter = "," | ";" | "\t";

export type DelimitedPreview = {
  rows: string[][];
  truncated: boolean;
  delimiter: DelimitedDelimiter;
  rowCount: number;
  columnCount: number;
};

export type DelimitedPreviewOptions = {
  maxRows?: number;
  maxColumns?: number;
  maxCellLength?: number;
};

export const DELIMITED_PREVIEW_MAX_ROWS = 100;
export const DELIMITED_PREVIEW_MAX_COLUMNS = 30;
export const DELIMITED_PREVIEW_MAX_CELL_LENGTH = 2000;

const DETECTION_BYTES = 64 * 1024;
const DETECTION_RECORDS = 20;

type RecordCounts = { commas: number; semicolons: number };

export function isDelimitedPath(path: string): boolean {
  const extension = fileExtension(path);
  return extension === "csv" || extension === "tsv";
}

export function filePreviewDelimiter(
  path: string,
  text: string,
): DelimitedDelimiter | null {
  const extension = fileExtension(path);
  if (extension === "tsv") return "\t";
  if (extension === "csv") return detectCsvDelimiter(text);
  return null;
}

function sampleRecords(text: string): RecordCounts[] {
  const records: RecordCounts[] = [];
  let commas = 0;
  let semicolons = 0;
  let hasContent = false;
  let fieldStart = true;
  let quoted = false;
  let afterCr = false;
  const start = text.charCodeAt(0) === 0xfeff ? 1 : 0;
  const limit = Math.min(text.length, start + DETECTION_BYTES);
  const finishRecord = () => {
    if (hasContent) records.push({ commas, semicolons });
    commas = 0;
    semicolons = 0;
    hasContent = false;
    fieldStart = true;
    quoted = false;
  };
  for (let index = start; index < limit && records.length < DETECTION_RECORDS; index++) {
    const char = text[index]!;
    if (afterCr) {
      afterCr = false;
      if (char === "\n") continue;
    }
    if (quoted) {
      hasContent = true;
      if (char === '"') {
        if (text[index + 1] === '"') index++;
        else quoted = false;
      }
      continue;
    }
    if (char === "\n" || char === "\r") {
      finishRecord();
      afterCr = char === "\r";
      continue;
    }
    if (char === '"' && fieldStart) {
      hasContent = true;
      quoted = true;
      fieldStart = false;
      continue;
    }
    hasContent = true;
    if (char === ",") {
      commas++;
      fieldStart = true;
    } else if (char === ";") {
      semicolons++;
      fieldStart = true;
    } else {
      fieldStart = false;
    }
  }
  if (records.length < DETECTION_RECORDS && hasContent) {
    records.push({ commas, semicolons });
  }
  return records;
}

export function detectCsvDelimiter(text: string): "," | ";" {
  const sample = text.replace(/^\uFEFF/, "");
  const directive = /^(?:"sep=(.)"|sep=(.))[\r\n]/.exec(sample);
  if (directive) {
    const declared = directive[1] ?? directive[2];
    if (declared === ";") return ";";
    if (declared === ",") return ",";
  }
  const records = sampleRecords(sample);
  const header = records[0];
  if (!header) return ",";
  const data = records.slice(1);
  if (data.length === 0) {
    return header.commas === 0 && header.semicolons > 0 ? ";" : ",";
  }
  let commaMatches = 0;
  let semicolonMatches = 0;
  for (const record of data) {
    if (record.commas === header.commas) commaMatches++;
    if (record.semicolons === header.semicolons) semicolonMatches++;
  }
  if (header.semicolons > 0 && semicolonMatches > commaMatches) return ";";
  if (header.commas > 0 && commaMatches >= semicolonMatches) return ",";
  return header.commas === 0 && header.semicolons > 0 ? ";" : ",";
}

export function parseDelimitedPreview(
  text: string,
  delimiter: DelimitedDelimiter,
  {
    maxRows = DELIMITED_PREVIEW_MAX_ROWS,
    maxColumns = DELIMITED_PREVIEW_MAX_COLUMNS,
    maxCellLength = DELIMITED_PREVIEW_MAX_CELL_LENGTH,
  }: DelimitedPreviewOptions = {},
): { rows: string[][]; truncated: boolean } {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  let truncated = false;
  let fieldStart = true;
  let rowStarted = false;
  const directive = /^(?:"sep=(.)"|sep=(.))\r?\n/.exec(
    text.slice(text.charCodeAt(0) === 0xfeff ? 1 : 0),
  );
  let index = text.charCodeAt(0) === 0xfeff ? 1 : 0;
  if (directive && (directive[1] ?? directive[2]) === delimiter) {
    index += directive[0].length;
  }
  while (index < text.length && (text[index] === "\r" || text[index] === "\n")) index++;

  const append = (value: string) => {
    if (cell.length <= maxCellLength) cell += value;
    else truncated = true;
  };
  const pushCell = () => {
    if (cell.length > maxCellLength) {
      let end = maxCellLength;
      const before = cell.charCodeAt(end - 1);
      const after = cell.charCodeAt(end);
      if (before >= 0xd800 && before <= 0xdbff && after >= 0xdc00 && after <= 0xdfff) end--;
      cell = cell.slice(0, end);
      truncated = true;
    }
    if (row.length < maxColumns) row.push(cell);
    else truncated = true;
    cell = "";
  };
  const pushRow = () => {
    rows.push(row);
    row = [];
  };

  for (; index < text.length; index++) {
    const char = text[index]!;
    rowStarted = true;
    if (quoted) {
      if (char === '"') {
        if (text[index + 1] === '"') {
          append('"');
          index++;
        } else {
          quoted = false;
        }
      } else {
        append(char);
      }
      continue;
    }
    if (char === '"' && fieldStart) {
      quoted = true;
      fieldStart = false;
      continue;
    }
    if (char === delimiter) {
      pushCell();
      fieldStart = true;
      continue;
    }
    if (char === "\r" || char === "\n") {
      pushCell();
      pushRow();
      if (char === "\r" && text[index + 1] === "\n") index++;
      fieldStart = true;
      rowStarted = false;
      if (rows.length === maxRows) {
        return { rows, truncated: truncated || index + 1 < text.length };
      }
      continue;
    }
    append(char);
    fieldStart = false;
  }

  if (rowStarted) {
    pushCell();
    pushRow();
  }
  return { rows, truncated: truncated || quoted };
}

export function parseDelimitedFile(path: string, text: string): DelimitedPreview | null {
  const delimiter = filePreviewDelimiter(path, text);
  if (!delimiter) return null;
  const parsed = parseDelimitedPreview(text, delimiter);
  let columnCount = 0;
  for (const row of parsed.rows) columnCount = Math.max(columnCount, row.length);
  return {
    rows: parsed.rows,
    truncated: parsed.truncated,
    delimiter,
    rowCount: Math.max(0, parsed.rows.length - 1),
    columnCount,
  };
}
