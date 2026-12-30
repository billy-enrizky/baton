import { describe, expect, test } from "bun:test";
import {
  buildFileViewHtml,
  fileIconKind,
  fileLineCount,
  fileLines,
  formatFileSize,
  languageForPath,
  splitHighlightedLines,
} from "../src/workspace/fileView";

describe("file view model", () => {
  test("maps extensions and file names to a highlight language", () => {
    expect(languageForPath("src/App.tsx")).toBe("typescript");
    expect(languageForPath("src/main.rs")).toBe("rust");
    expect(languageForPath("README.md")).toBe("markdown");
    expect(languageForPath("Dockerfile")).toBe("dockerfile");
    expect(languageForPath("Makefile")).toBe("makefile");
    expect(languageForPath("Cargo.toml")).toBe("ini");
    expect(languageForPath("notes.txt")).toBeNull();
  });

  test("classifies files into icon kinds by name and extension", () => {
    expect(fileIconKind("package-lock.json")).toBe("lock");
    expect(fileIconKind("Cargo.lock")).toBe("lock");
    expect(fileIconKind("package.json")).toBe("config");
    expect(fileIconKind("tsconfig.node.json")).toBe("config");
    expect(fileIconKind("vite.config.ts")).toBe("config");
    expect(fileIconKind("assets/logo.png")).toBe("image");
    expect(fileIconKind("data/table.csv")).toBe("table");
    expect(fileIconKind("docs/guide.md")).toBe("docs");
    expect(fileIconKind("src/main.ts")).toBe("code");
    expect(fileIconKind("logs/run.log")).toBe("text");
    expect(fileIconKind("LICENSE")).toBe("file");
  });

  test("splits source into editor lines without a phantom trailing line", () => {
    expect(fileLines("a\nb\n")).toEqual(["a", "b"]);
    expect(fileLines("a\n\nb")).toEqual(["a", "", "b"]);
    expect(fileLines("")).toEqual([]);
    expect(fileLineCount("a\nb\n")).toBe(2);
    expect(fileLineCount("")).toBe(0);
  });

  test("escapes HTML in plain files and numbers every line", () => {
    const html = buildFileViewHtml("<b>x</b>\ny\n", null);
    expect(html).toContain("&lt;b&gt;x&lt;/b&gt;");
    expect(html).not.toContain("<b>");
    expect(html.match(/file-viewer__line/g)?.length).toBe(2);
    expect(html).toContain('file-viewer__num" aria-hidden="true">1<');
    expect(html).toContain('file-viewer__num" aria-hidden="true">2<');
  });

  test("highlights a known language and keeps line spans balanced", () => {
    const html = buildFileViewHtml("fn main() {\n  let x = 1;\n}\n", "rust");
    expect(html).toContain("hljs-keyword");
    expect(html.match(/file-viewer__line/g)?.length).toBe(3);
    const open = (html.match(/<span/g) ?? []).length;
    const close = (html.match(/<\/span>/g) ?? []).length;
    expect(open).toBe(close);
  });

  test("formats file sizes for preview metadata and notices", () => {
    expect(formatFileSize(0)).toBe("0 B");
    expect(formatFileSize(1023)).toBe("1023 B");
    expect(formatFileSize(1536)).toBe("1.5 KB");
    expect(formatFileSize(512 * 1024)).toBe("512 KB");
    expect(formatFileSize(2_500_000)).toBe("2.4 MB");
    expect(formatFileSize(-1)).toBe("");
  });

  test("reopens an open span on every line it crosses", () => {
    expect(splitHighlightedLines('<span class="a">one\ntwo</span>')).toEqual([
      '<span class="a">one</span>',
      '<span class="a">two</span>',
    ]);
    expect(splitHighlightedLines("plain")).toEqual(["plain"]);
  });
});
