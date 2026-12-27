import { describe, expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { COLLAPSED_ROWS, MessageBody, shouldStartCollapsed } from "../src/workspace/MessageBody";
import { sanitize } from "./sanitize";

describe("message body", () => {
  test("a short assistant output stays open", () => {
    const markup = renderToStaticMarkup(<MessageBody text="hello" role="assistant" sanitize={sanitize} />);
    expect(markup).toContain("hello");
    expect(markup).not.toContain("Show more");
  });

  test("a long assistant output starts collapsed", () => {
    const text = Array.from({ length: COLLAPSED_ROWS + 1 }, (_, index) => `line ${index}`).join("\n");
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" sanitize={sanitize} />);
    expect(markup).toContain('data-collapsed="true"');
    expect(markup).toContain("Show more");
    expect(markup).toContain('aria-expanded="false"');
  });

  test("a long user prompt stays open", () => {
    const text = "x".repeat(3000);
    expect(shouldStartCollapsed(text, "user")).toBe(false);
    const markup = renderToStaticMarkup(<MessageBody text={text} role="user" sanitize={sanitize} />);
    expect(markup).not.toContain("Show more");
  });

  test("a reasoning body never collapses inside its own disclosure", () => {
    const text = Array.from({ length: COLLAPSED_ROWS + 1 }, (_, index) => `line ${index}`).join("\n");
    expect(shouldStartCollapsed(text, "reasoning")).toBe(false);
    const markup = renderToStaticMarkup(<MessageBody text={text} role="reasoning" sanitize={sanitize} />);
    expect(markup).not.toContain("Show more");
  });

  test("a live stream starts open and can be collapsed", () => {
    const text = "line\n".repeat(COLLAPSED_ROWS * 2);
    const markup = renderToStaticMarkup(<MessageBody text={text} role="assistant" live sanitize={sanitize} />);
    expect(markup).toContain("Show less");
    expect(markup).toContain('aria-expanded="true"');
    expect(markup).not.toContain('data-collapsed="true"');
  });
});
