import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { MessageBody } from "../src/workspace/MessageBody";
import { sanitize } from "./sanitize";

const body = (text: string, role = "assistant", live = false) =>
  renderToStaticMarkup(<MessageBody text={text} role={role} live={live} sanitize={sanitize} />);

describe("rich transcript rendering", () => {
  test("renders a table with alignment and per-cell labels", () => {
    const markup = body("| Name | Count |\n| :--- | ---: |\n| alpha | 1 |\n| beta | 2 |");
    expect(markup).toContain("<table>");
    expect(markup).toContain("<th");
    expect(markup).toContain('align="left"');
    expect(markup).toContain('align="right"');
    expect(markup).toContain('data-label="Name"');
    expect(markup).toContain("alpha");
  });

  test("a table cell keeps math in one cell and labels every column", () => {
    const markup = body("| Formula | Value |\n| --- | ---: |\n| $\\frac{a}{b}$ | 0.5 |");
    expect(markup).toContain("<table>");
    expect(markup).toContain('data-label="Formula"');
    expect(markup).toContain('data-label="Value"');
    expect(markup.match(/<td/g)?.length).toBe(2);
    expect(markup).toContain("md-math");
    expect(markup).toContain('align="right"');
  });

  test("keeps prose around the table", () => {
    const text = "Here is the result:\n\n| A |\n| --- |\n| 1 |\n\nDone.";
    const markup = body(text);
    expect(markup).toContain("Here is the result:");
    expect(markup).toContain("<table>");
    expect(markup).toContain("Done.");
  });

  test("a long table starts collapsed", () => {
    const rows = Array.from({ length: 30 }, (_, index) => `| row ${index} | ${index} |`).join("\n");
    const text = `| Name | Value |\n| --- | --- |\n${rows}`;
    const markup = body(text);
    expect(markup).toContain('data-collapsed="true"');
    expect(markup).toContain("Show more");
  });

  test("a live stream renders rich Markdown while streaming", () => {
    const text = Array.from({ length: 20 }, () => "| A |\n| --- |\n| 1 |").join("\n");
    const markup = body(text, "assistant", true);
    expect(markup).toContain("<table>");
    expect(markup).toContain('data-streaming="true"');
    expect(markup).toContain("Show less");
  });
});
