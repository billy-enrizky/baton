import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { MessageBody } from "../src/workspace/MessageBody";

describe("table rendering", () => {
  test("renders a table with alignment and per-cell labels", () => {
    const text = "| Name | Count |\n| :--- | ---: |\n| alpha | 1 |\n| beta | 2 |";
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" />);
    expect(markup).toContain("<table>");
    expect(markup).toContain("<th");
    expect(markup).toContain('data-align="left"');
    expect(markup).toContain('data-align="right"');
    expect(markup).toContain('data-label="Name"');
    expect(markup).toContain("alpha");
  });

  test("keeps prose around the table", () => {
    const text = "Here is the result:\n\n| A |\n| --- |\n| 1 |\n\nDone.";
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" />);
    expect(markup).toContain("Here is the result:");
    expect(markup).toContain("<table>");
    expect(markup).toContain("Done.");
  });

  test("a long table starts collapsed", () => {
    const rows = Array.from({ length: 30 }, (_, index) => `| row ${index} | ${index} |`).join("\n");
    const text = `| Name | Value |\n| --- | --- |\n${rows}`;
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" />);
    expect(markup).toContain('data-collapsed="true"');
    expect(markup).toContain("Show more");
  });
});
