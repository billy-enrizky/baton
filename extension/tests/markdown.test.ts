import { describe, expect, test } from "bun:test";
import { renderMarkdown } from "../src/workspace/markdown";
import { sanitize } from "./sanitize";

const raw = (html: string) => html;

describe("markdown rendering", () => {
  test("a GFM table keeps alignment and per-cell labels", () => {
    const html = renderMarkdown("| Name | Count |\n| :--- | ---: |\n| alpha | 1 |", raw);
    expect(html).toContain('class="table-wrap"');
    expect(html).toContain("<table>");
    expect(html).toContain('align="left"');
    expect(html).toContain('align="right"');
    expect(html).toContain('data-label="Name"');
  });

  test("inline markup becomes elements", () => {
    const html = renderMarkdown("**bold** and `code` and *italic*", raw);
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain("<em>italic</em>");
  });

  test("heading levels and nested lists keep their structure", () => {
    const html = renderMarkdown(
      [
        "# One",
        "## Two",
        "### Three",
        "#### Four",
        "##### Five",
        "###### Six",
        "",
        "- outer",
        "  - inner",
        "",
        "1. first",
        "   1. nested",
      ].join("\n"),
      raw,
    );
    for (const tag of ["h1", "h2", "h3", "h4", "h5", "h6"]) {
      expect(html).toContain(`<${tag}>`);
    }
    expect(html).toContain("<li>outer<ul>\n<li>inner</li>\n</ul>\n</li>");
    expect(html).toContain("<li>first<ol>\n<li>nested</li>\n</ol>\n</li>");
  });

  test("a known code fence gets highlight classes", () => {
    const html = renderMarkdown("```rust\nfn main() {}\n```", raw);
    expect(html).toContain('class="hljs language-rust"');
    expect(html).toContain("hljs-keyword");
  });

  test("an unknown language is escaped", () => {
    const html = renderMarkdown("```unknown\n<script>alert(1)</script>\n```", raw);
    expect(html).toContain("&lt;script&gt;");
    expect(html).not.toContain("<script>");
  });

  test("links open outside the workspace", () => {
    const html = renderMarkdown("[Baton](https://example.com)", raw);
    expect(html).toContain('target="_blank"');
    expect(html).toContain('rel="noreferrer"');
    const clean = renderMarkdown("[Baton](https://example.com)", sanitize);
    expect(clean).toContain('target="_blank"');
    expect(clean).toContain('rel="noreferrer"');
  });

  test("the sanitizer removes model-authored copy controls", () => {
    const html = renderMarkdown(
      '<span data-code-block><span data-copy-code role="button" tabindex="0">Fake</span><code>payload</code></span>',
      sanitize,
    );
    expect(html).not.toContain("data-copy-code");
    expect(html).not.toContain("data-code-block");
  });

  test("the sanitizer removes controls and raw scripts", () => {
    const html = renderMarkdown(
      "<style>body{display:none}</style><button>go</button>\n\n<script>alert(1)</script>\n\n[x](javascript:alert(1))",
      sanitize,
    );
    expect(html).not.toContain("<style>");
    expect(html).not.toContain("<button>");
    expect(html).not.toContain("<script>");
    expect(html).not.toContain("javascript:");
    expect(sanitize('<img src="https://example.com/pixel.png">')).not.toContain("<img");
  });
});
