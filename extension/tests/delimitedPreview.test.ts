import { describe, expect, test } from "bun:test";
import {
  detectCsvDelimiter,
  filePreviewDelimiter,
  isDelimitedPath,
  parseDelimitedFile,
  parseDelimitedPreview,
} from "../src/workspace/delimitedPreview";

describe("delimited file previews", () => {
  test("recognizes CSV and TSV paths and detects their delimiter", () => {
    expect(isDelimitedPath("data/people.csv")).toBe(true);
    expect(isDelimitedPath("data/people.tsv")).toBe(true);
    expect(isDelimitedPath("data/people.json")).toBe(false);
    expect(filePreviewDelimiter("data/people.tsv", "a\tb\n1\t2")).toBe("\t");
    expect(filePreviewDelimiter("data/people.csv", "a,b\n1,2")).toBe(",");
    expect(filePreviewDelimiter("data/people.csv", "a;b\n1;2")).toBe(";");
    expect(filePreviewDelimiter("notes.txt", "a,b")).toBeNull();
  });

  test("preserves quoted separators, escaped quotes, blank cells and line breaks", () => {
    expect(
      parseDelimitedPreview(
        '\uFEFFname,notes,empty\r\n"A, B","say ""hi""\nagain",\r\n',
        ",",
      ),
    ).toEqual({
      rows: [
        ["name", "notes", "empty"],
        ["A, B", 'say "hi"\nagain', ""],
      ],
      truncated: false,
    });
    expect(parseDelimitedPreview("one\ttwo\n\tthree", "\t").rows).toEqual([
      ["one", "two"],
      ["", "three"],
    ]);
  });

  test("detects semicolon CSVs while leaving decimal commas alone", () => {
    expect(detectCsvDelimiter("Mass, kg;Count\n5;2")).toBe(";");
    expect(detectCsvDelimiter("a;b\r\n1;2,5")).toBe(";");
    expect(detectCsvDelimiter('name,notes\nAlice,"a;b;c"')).toBe(",");
    expect(detectCsvDelimiter("a,b;c")).toBe(",");
    expect(detectCsvDelimiter("1,5;2,5;\"Blue\"")).toBe(",");
    expect(
      parseDelimitedPreview(
        'Item;Price, EUR;Notes\nBolt;12,50;"Blue; large"\nNut;9,90;"Red\nMedium"',
        ";",
      ).rows,
    ).toEqual([
      ["Item", "Price, EUR", "Notes"],
      ["Bolt", "12,50", "Blue; large"],
      ["Nut", "9,90", "Red\nMedium"],
    ]);
  });

  test("skips an explicit sep=; directive and keeps it in the raw source", () => {
    expect(detectCsvDelimiter('"sep=;"\nItem;Qty;Price\nTea;2;2,50')).toBe(";");
    expect(
      parseDelimitedPreview('"sep=;"\nItem;Qty;Price\nTea;2;2,50', ";").rows,
    ).toEqual([
      ["Item", "Qty", "Price"],
      ["Tea", "2", "2,50"],
    ]);
    expect(parseDelimitedPreview("sep=;\nItem;Qty\nTea;2", ";").rows).toEqual([
      ["Item", "Qty"],
      ["Tea", "2"],
    ]);
    expect(detectCsvDelimiter('"sep=;",price\nTea,2')).toBe(",");
    expect(parseDelimitedPreview('"sep=;",price\nTea,2', ",").rows[1]).toEqual([
      "Tea",
      "2",
    ]);
  });

  test("keeps interior blank rows and trims leading blank lines", () => {
    expect(parseDelimitedPreview("\n\nA\tB\n\n1\t2\n", "\t").rows).toEqual([
      ["A", "B"],
      [""],
      ["1", "2"],
    ]);
    expect(parseDelimitedPreview("\uFEFF\r\n\r\nItem;Price\r\nBolt;3,5\r\n", ";").rows).toEqual([
      ["Item", "Price"],
      ["Bolt", "3,5"],
    ]);
  });

  test("bounds rows, columns and cell length and reports partial content", () => {
    const table = parseDelimitedPreview(
      Array.from({ length: 101 }, () =>
        Array.from({ length: 31 }, () => "x".repeat(2001)).join(","),
      ).join("\n"),
      ",",
    );
    expect(table.truncated).toBe(true);
    expect(table.rows).toHaveLength(100);
    expect(table.rows[0]).toHaveLength(30);
    expect(table.rows[0]?.[0]).toHaveLength(2000);
    expect(parseDelimitedPreview('a,"unfinished', ",").truncated).toBe(true);
  });

  test("does not split a surrogate pair at the cell cap", () => {
    const value = `${"a".repeat(1999)}😀`;
    const cell = parseDelimitedPreview(`"${value}"`, ",", { maxCellLength: 2000 }).rows[0]?.[0];
    expect(cell).toBe("a".repeat(1999));
    expect(cell?.length).toBeLessThanOrEqual(2000);
  });

  test("parses a CSV file into a header and bounded data rows", () => {
    const preview = parseDelimitedFile(
      "reports/people.csv",
      "name,role\nAda,engineer\nGrace,admiral\n",
    );
    expect(preview).toEqual({
      rows: [
        ["name", "role"],
        ["Ada", "engineer"],
        ["Grace", "admiral"],
      ],
      truncated: false,
      delimiter: ",",
      rowCount: 2,
      columnCount: 2,
    });
    expect(parseDelimitedFile("notes.txt", "not a table")).toBeNull();
  });
});
