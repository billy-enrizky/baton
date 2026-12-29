import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { HiddenProjectsSection } from "../src/workspace/HiddenProjectsSection";

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: "https://example.test",
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  navigator: dom.window.navigator,
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

describe("HiddenProjectsSection DOM", () => {
  test("starts collapsed, expands on click, and restores a project", async () => {
    const shown: string[] = [];
    const projects = [
      { cwd: "/work/site", label: "site" },
      { cwd: "/work/api", label: "api" },
    ];
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <HiddenProjectsSection
          projects={projects}
          onShow={(cwd) => {
            shown.push(cwd);
          }}
        />,
      );
    });
    const section = document.querySelector<HTMLElement>("[data-hidden-projects]");
    expect(section?.textContent).toContain("Hiding 2 projects");
    const toggle = section?.querySelector<HTMLElement>('[data-action="toggle-hidden-projects"]');
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector("[data-hidden-project]")).toBeNull();

    await act(async () => {
      toggle?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");
    const rows = document.querySelectorAll<HTMLElement>("[data-hidden-project]");
    expect(rows.length).toBe(2);
    expect(rows[0]?.textContent).toContain("site");
    const show = rows[0]?.querySelector<HTMLElement>('[data-action="show-project"]');
    expect(show?.getAttribute("aria-label")).toBe("Show site in the sidebar");
    await act(async () => {
      show?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(shown).toEqual(["/work/site"]);
    await act(async () => root.unmount());
  });

  test("uses the singular label and renders nothing when empty", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <HiddenProjectsSection
          projects={[{ cwd: "/work/site", label: "site" }]}
          onShow={() => {}}
        />,
      );
    });
    expect(document.querySelector("[data-hidden-projects]")?.textContent).toContain(
      "Hiding 1 project",
    );
    await act(async () => {
      root.render(<HiddenProjectsSection projects={[]} onShow={() => {}} />);
    });
    expect(document.querySelector("[data-hidden-projects]")).toBeNull();
    await act(async () => root.unmount());
  });
});
