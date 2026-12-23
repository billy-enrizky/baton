import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { COLLAPSED_ROWS, MessageBody, shouldStartCollapsed } from "../src/workspace/MessageBody";

describe("message body", () => {
  test("a short assistant output stays open", () => {
    const markup = renderToStaticMarkup(<MessageBody text="hello" role="assistant" />);
    expect(markup).toContain("hello");
    expect(markup).not.toContain("Show more");
  });

  test("a long assistant output starts collapsed", () => {
    const text = Array.from({ length: COLLAPSED_ROWS + 1 }, (_, index) => `line ${index}`).join("\n");
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" />);
    expect(markup).toContain('data-collapsed="true"');
    expect(markup).toContain("Show more");
    expect(markup).toContain('aria-expanded="false"');
  });

  test("a long user prompt stays open", () => {
    const text = "x".repeat(3000);
    expect(shouldStartCollapsed(text, "user")).toBe(false);
    const markup = renderToStaticMarkup(<MessageBody text={text} role="user" />);
    expect(markup).not.toContain("Show more");
  });

  test("a live stream starts open and can be collapsed", () => {
    const text = "line\n".repeat(COLLAPSED_ROWS * 2);
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" live />);
    expect(markup).toContain("Show less");
    expect(markup).toContain('aria-expanded="true"');
    expect(markup).not.toContain('data-collapsed="true"');
  });
});
