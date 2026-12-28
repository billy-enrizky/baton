import { describe, expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { SidebarSkeleton } from "../src/workspace/SidebarSkeleton";
import { WorkerGlyph } from "../src/workspace/WorkerGlyph";

describe("calm status and loading marks", () => {
  test("the sidebar skeleton announces loading and matches three thread rows", () => {
    const html = renderToStaticMarkup(createElement(SidebarSkeleton));
    expect(html).toContain('role="status"');
    expect(html).toContain('aria-label="Loading threads"');
    expect(html).toContain('aria-busy="true"');
    expect(html.match(/sidebar__skeleton-row/g)?.length).toBe(3);
    expect(html.match(/class="sidebar__skeleton-line sidebar__skeleton-line--/g)?.length).toBe(9);
    expect(html).not.toContain("animation");
  });

  test("a running worker chip draws a static dot grid", () => {
    const html = renderToStaticMarkup(
      createElement(WorkerGlyph, { glyph: "running", chip: true }),
    );
    expect(html).toContain("worker-glyph__dot-grid");
    expect(html.match(/<span><\/span>/g)?.length).toBe(9);
    expect(html).not.toContain("animation-delay");
  });
});
