import { describe, expect, test } from "bun:test";
import { transcriptBlocks } from "../src/workspace/markdown";

describe("transcript blocks", () => {
  test("a pipe table becomes a table block between prose", () => {
    const blocks = transcriptBlocks(
      "before\n\n| Name | Count |\n| :--- | ---: |\n| a | 1 |\n| b | 2 |\n\nafter",
    );
    expect(blocks).toEqual([
      { kind: "text", text: "before\n" },
      {
        kind: "table",
        header: ["Name", "Count"],
        aligns: ["left", "right"],
        rows: [
          ["a", "1"],
          ["b", "2"],
        ],
      },
      { kind: "text", text: "\nafter" },
    ]);
  });

  test("an escaped pipe stays in its cell", () => {
    const blocks = transcriptBlocks("| a \\| b | c |\n| --- | --- |\n| d | e |");
    expect(blocks).toHaveLength(1);
    expect(blocks[0]).toEqual({
      kind: "table",
      header: ["a | b", "c"],
      aligns: [null, null],
      rows: [["d", "e"]],
    });
  });

  test("a separator with the wrong width stays text", () => {
    const blocks = transcriptBlocks("| a | b |\n| --- |");
    expect(blocks).toEqual([{ kind: "text", text: "| a | b |\n| --- |" }]);
  });

  test("plain pipes without an outer edge stay text", () => {
    const blocks = transcriptBlocks("a | b\nc | d");
    expect(blocks).toEqual([{ kind: "text", text: "a | b\nc | d" }]);
  });

  test("a one-column table is a table", () => {
    const blocks = transcriptBlocks("| only |\n| --- |\n| x |");
    expect(blocks).toHaveLength(1);
    expect(blocks[0]).toEqual({
      kind: "table",
      header: ["only"],
      aligns: [null],
      rows: [["x"]],
    });
  });
});
