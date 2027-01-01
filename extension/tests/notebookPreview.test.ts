import { describe, expect, test } from "bun:test";
import {
  NOTEBOOK_CELL_LIMIT,
  isNotebookPath,
  parseNotebookPreview,
} from "../src/workspace/notebookPreview";

function notebook(cells: unknown[], metadata: Record<string, unknown> = {}) {
  return JSON.stringify({ nbformat: 4, metadata, cells });
}

const TINY_PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

function crc32(bytes: Uint8Array) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function pngWithSize(width: number, height: number) {
  const bytes = Buffer.from(TINY_PNG, "base64");
  bytes.writeUInt32BE(width, 16);
  bytes.writeUInt32BE(height, 20);
  bytes.writeUInt32BE(crc32(bytes.subarray(12, 29)), 29);
  return bytes.toString("base64");
}

describe("notebook preview", () => {
  test("reads markdown and code cells with their outputs", () => {
    const model = parseNotebookPreview(
      notebook(
        [
          { cell_type: "markdown", source: ["# Title\n", "body"] },
          {
            cell_type: "code",
            execution_count: 3,
            source: "print(1)",
            outputs: [
              { output_type: "stream", text: ["1\n"] },
              { output_type: "execute_result", data: { "text/plain": ["2"] } },
              { output_type: "display_data", data: { "image/png": TINY_PNG } },
              {
                output_type: "error",
                ename: "ValueError",
                evalue: "bad",
                traceback: ["line 1", "line 2"],
              },
            ],
          },
        ],
        { language_info: { name: "python" } },
      ),
    );
    expect(model).not.toBeNull();
    expect(model!.language).toBe("python");
    expect(model!.truncated).toBe(false);
    expect(model!.cells).toHaveLength(2);
    expect(model!.cells[0]!).toEqual({
      kind: "markdown",
      source: "# Title\nbody",
      outputs: [],
      executionCount: null,
    });
    expect(model!.cells[1]!.kind).toBe("code");
    expect(model!.cells[1]!.executionCount).toBe(3);
    expect(model!.cells[1]!.outputs).toEqual([
      { kind: "text", text: "1\n" },
      { kind: "text", text: "2" },
      { kind: "image", dataUrl: `data:image/png;base64,${TINY_PNG}` },
      { kind: "error", text: "line 1\nline 2" },
    ]);
  });

  test("recognizes the notebook path and rejects other JSON", () => {
    expect(isNotebookPath("analysis/demo.ipynb")).toBe(true);
    expect(isNotebookPath("analysis/demo.json")).toBe(false);
    expect(parseNotebookPreview("not json")).toBeNull();
    expect(parseNotebookPreview(JSON.stringify({ hello: "world" }))).toBeNull();
    expect(parseNotebookPreview(JSON.stringify({ cells: "nope" }))).toBeNull();
    expect(parseNotebookPreview(JSON.stringify({ cells: [] }))?.cells).toEqual([]);
  });

  test("stops at the cell limit", () => {
    const cells = Array.from({ length: NOTEBOOK_CELL_LIMIT + 5 }, (_, index) => ({
      cell_type: "markdown",
      source: `cell ${index}`,
    }));
    const model = parseNotebookPreview(notebook(cells))!;
    expect(model.cells).toHaveLength(NOTEBOOK_CELL_LIMIT);
    expect(model.truncated).toBe(true);
  });

  test("reports the cell limit reached inside a truncated notebook", () => {
    const cells = Array.from({ length: NOTEBOOK_CELL_LIMIT + 5 }, (_, index) => ({
      cell_type: "markdown",
      source: `cell ${index}`,
    }));
    const full = notebook(cells);
    const cut = full.slice(0, full.indexOf(`"cell ${NOTEBOOK_CELL_LIMIT + 4}"`));
    const model = parseNotebookPreview(cut)!;
    expect(model.partial).toBe(true);
    expect(model.truncated).toBe(true);
    expect(model.cells).toHaveLength(NOTEBOOK_CELL_LIMIT);
  });

  test("recovers complete cells from a truncated notebook", () => {
    const full = notebook(
      [
        { cell_type: "markdown", source: ["# First\n"] },
        { cell_type: "code", source: [`print("${"x".repeat(600)}")`], outputs: [] },
      ],
      { language_info: { name: "python" } },
    );
    const cut = full.slice(0, full.indexOf("print(") + 6);
    const model = parseNotebookPreview(cut)!;
    expect(model.partial).toBe(true);
    expect(model.truncated).toBe(false);
    expect(model.cells).toHaveLength(1);
    expect(model.cells[0]).toMatchObject({ kind: "markdown", source: "# First\n" });
    expect(model.language).toBe("python");
    expect(parseNotebookPreview(cut.slice(0, 40))).toBeNull();
  });

  test("drops notebook output images over the pixel limit or without a PNG header", () => {
    const huge = pngWithSize(100_000, 100_000);
    const model = parseNotebookPreview(
      notebook([
        {
          cell_type: "code",
          source: "plot()",
          outputs: [
            { output_type: "display_data", data: { "image/png": huge } },
            { output_type: "display_data", data: { "image/png": TINY_PNG } },
            { output_type: "display_data", data: { "image/png": "iVBORw0KGgo=" } },
          ],
        },
      ]),
    )!;
    expect(model.cells[0]!.outputs).toEqual([
      { kind: "image", dataUrl: `data:image/png;base64,${TINY_PNG}` },
    ]);
  });

  test("keeps the kernel fallback language and clips long outputs", () => {
    const long = "x".repeat(9000);
    const model = parseNotebookPreview(
      notebook(
        [
          {
            cell_type: "code",
            source: "x",
            outputs: [{ output_type: "stream", text: long }],
          },
          { cell_type: "raw", source: "raw" },
        ],
        { kernelspec: { language: "r" } },
      ),
    )!;
    expect(model.language).toBe("r");
    expect(model.cells[1]!).toMatchObject({ kind: "raw" });
    expect(model.cells[0]!.outputs[0]).toMatchObject({ kind: "text" });
    expect((model.cells[0]!.outputs[0] as { text: string }).text.length).toBeLessThan(9000);
  });
});
