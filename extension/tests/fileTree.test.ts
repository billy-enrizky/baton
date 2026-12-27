import { describe, expect, test } from "bun:test";
import {
  buildFileTree,
  directoryPaths,
  filterFilePaths,
} from "../src/workspace/fileTree";

const PATHS = [
  "README.md",
  "src/main.rs",
  "src/lib/util.ts",
  "docs/a.md",
  "docs/b.md",
];

describe("file tree model", () => {
  test("nests folders before files and sorts each level by name", () => {
    const tree = buildFileTree(PATHS, new Set());
    expect(
      tree.rows.map((row) => `${row.depth}:${row.kind}:${row.path}`),
    ).toEqual([
      "0:dir:docs",
      "1:file:docs/a.md",
      "1:file:docs/b.md",
      "0:dir:src",
      "1:dir:src/lib",
      "2:file:src/lib/util.ts",
      "1:file:src/main.rs",
      "0:file:README.md",
    ]);
    expect(tree.files).toEqual([
      "docs/a.md",
      "docs/b.md",
      "src/lib/util.ts",
      "src/main.rs",
      "README.md",
    ]);
  });

  test("collapsing a folder hides every descendant and keeps the folder row", () => {
    const tree = buildFileTree(PATHS, new Set(["src"]));
    expect(tree.rows.map((row) => row.path)).toEqual([
      "docs",
      "docs/a.md",
      "docs/b.md",
      "src",
      "README.md",
    ]);
    const src = tree.rows.find((row) => row.path === "src");
    expect(src).toEqual({
      kind: "dir",
      path: "src",
      name: "src",
      depth: 0,
      collapsed: true,
    });
  });

  test("filtering ignores collapsed folders and shows matched paths", () => {
    const filtered = filterFilePaths(PATHS, "SRC ts");
    expect(filtered).toEqual(["src/lib/util.ts"]);
    const tree = buildFileTree(filtered, new Set(["src", "src/lib"]), true);
    expect(tree.rows.map((row) => `${row.kind}:${row.path}`)).toEqual([
      "dir:src",
      "dir:src/lib",
      "file:src/lib/util.ts",
    ]);
    expect(tree.rows[0]).toMatchObject({ collapsed: false });
  });

  test("an empty query keeps every path and hidden files stay listed", () => {
    expect(filterFilePaths([".env", "src/main.rs"], "   ")).toEqual([
      ".env",
      "src/main.rs",
    ]);
    const tree = buildFileTree([".env", "src/main.rs"], new Set());
    expect(tree.files).toContain(".env");
  });

  test("directoryPaths lists every ancestor once in sorted order", () => {
    expect(directoryPaths(PATHS)).toEqual(["docs", "src", "src/lib"]);
    expect(directoryPaths(["a/b/c/d.txt", "a/b/e.txt", "top.txt"])).toEqual([
      "a",
      "a/b",
      "a/b/c",
    ]);
  });

  test("strips a leading dot-slash", () => {
    const tree = buildFileTree(["./src/main.rs", "./docs/a.md"], new Set());
    expect(tree.rows.map((row) => row.path)).toEqual([
      "docs",
      "docs/a.md",
      "src",
      "src/main.rs",
    ]);
  });
});
