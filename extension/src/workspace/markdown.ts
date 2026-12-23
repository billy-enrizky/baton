export type TableAlign = "left" | "center" | "right" | null;

export type TranscriptBlock =
  | { kind: "text"; text: string }
  | { kind: "table"; header: string[]; aligns: TableAlign[]; rows: string[][] };

function tableCells(line: string): string[] | null {
  const trimmed = line.trim();
  if (!trimmed.startsWith("|") || !trimmed.endsWith("|") || trimmed.length < 2) return null;
  const cells: string[] = [];
  let cell = "";
  for (let index = 1; index < trimmed.length - 1; index += 1) {
    const character = trimmed.charAt(index);
    if (character === "\\" && trimmed.charAt(index + 1) === "|") {
      cell += "|";
      index += 1;
    } else if (character === "|") {
      cells.push(cell.trim());
      cell = "";
    } else {
      cell += character;
    }
  }
  cells.push(cell.trim());
  return cells;
}

function tableAligns(cells: string[]): TableAlign[] | null {
  const aligns: TableAlign[] = [];
  for (const cell of cells) {
    if (!/^:?-+:?$/.test(cell)) return null;
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    aligns.push(left && right ? "center" : left ? "left" : right ? "right" : null);
  }
  return aligns;
}

export function transcriptBlocks(text: string): TranscriptBlock[] {
  const lines = text.split("\n");
  const blocks: TranscriptBlock[] = [];
  let textLines: string[] = [];
  const flush = () => {
    if (textLines.length === 0) return;
    const joined = textLines.join("\n");
    if (joined.trim().length > 0) blocks.push({ kind: "text", text: joined });
    textLines = [];
  };
  let index = 0;
  while (index < lines.length) {
    const header = tableCells(lines[index] ?? "");
    const separator = header && index + 1 < lines.length ? tableCells(lines[index + 1] ?? "") : null;
    const aligns =
      header && separator && separator.length === header.length ? tableAligns(separator) : null;
    if (header && aligns) {
      const rows: string[][] = [];
      let cursor = index + 2;
      while (cursor < lines.length) {
        const row = tableCells(lines[cursor] ?? "");
        if (!row || row.length !== header.length) break;
        rows.push(row);
        cursor += 1;
      }
      flush();
      blocks.push({ kind: "table", header, aligns, rows });
      index = cursor;
      continue;
    }
    textLines.push(lines[index] ?? "");
    index += 1;
  }
  flush();
  return blocks;
}
