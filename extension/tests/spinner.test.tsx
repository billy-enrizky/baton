import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { BusyLabel, LoadingLine, Spinner } from "../src/workspace/Spinner";

describe("shared loading spinner", () => {
  test("renders a decorative ring by default", () => {
    const html = renderToStaticMarkup(createElement(Spinner));
    expect(html).toContain("data-spinner");
    expect(html).toContain("spinner__ring");
    expect(html).toContain('aria-hidden="true"');
    expect(html).not.toContain('role="status"');
    expect(html).not.toContain("animation");
  });

  test("announces itself when it is the only loading signal", () => {
    const html = renderToStaticMarkup(createElement(Spinner, { label: "Loading models" }));
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-label="Loading models"');
    expect(html).not.toMatch(/class="spinner"[^>]*aria-hidden/);
  });

  test("BusyLabel pairs the spinner with the busy copy", () => {
    const html = renderToStaticMarkup(createElement(BusyLabel, null, "Refreshing..."));
    expect(html).toContain("spinner-label");
    expect(html).toContain("data-spinner");
    expect(html).toContain("Refreshing...");
  });

  test("LoadingLine marks the row busy and announces the copy", () => {
    const html = renderToStaticMarkup(
      createElement(LoadingLine, {
        className: "workspace__detail",
        children: "Loading models...",
      }),
    );
    expect(html).toContain("workspace__detail loading-line");
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-busy="true"');
    expect(html).toContain("data-spinner");
    expect(html).toContain("Loading models...");
  });

  test("LoadingLine defaults to the detail copy class", () => {
    const html = renderToStaticMarkup(
      createElement(LoadingLine, { children: "Loading..." }),
    );
    expect(html).toContain('class="workspace__detail loading-line"');
  });
});
