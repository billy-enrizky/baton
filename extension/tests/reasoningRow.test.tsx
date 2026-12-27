import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ReasoningRow, reasoningHeadline } from "../src/workspace/ReasoningRow";
import { sanitize } from "./sanitize";

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: "https://example.test",
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
  ResizeObserver: globalThis.ResizeObserver,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  navigator: dom.window.navigator,
  ResizeObserver: class {
    observe() {}
    disconnect() {}
  },
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

describe("reasoning row", () => {
  test("matches Orca's headline states", () => {
    expect(reasoningHeadline(true)).toBe("Reasoning");
    expect(reasoningHeadline(false)).toBe("Thought");
  });

  test("a stored row reads Thought and discloses its markdown body on click", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<ReasoningRow messageId={7} text="**Planning** the parser" sanitize={sanitize} />);
    });
    const row = document.querySelector<HTMLElement>('[data-reasoning-row="7"]');
    expect(row?.textContent).toContain("Thought");
    expect(row?.querySelector("[data-reasoning-body]")).toBeNull();
    const trigger = row?.querySelector<HTMLElement>('[data-action="toggle-reasoning"]');
    expect(trigger?.getAttribute("aria-expanded")).toBe("false");
    await act(async () => {
      trigger?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(trigger?.getAttribute("aria-expanded")).toBe("true");
    const body = row?.querySelector<HTMLElement>("[data-reasoning-body]");
    expect(body?.textContent).toContain("Planning the parser");
    expect(body?.querySelector("strong")?.textContent).toBe("Planning");
    await act(async () => {
      trigger?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(row?.querySelector("[data-reasoning-body]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("a live row reads Reasoning and streams its open body", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<ReasoningRow text="weighing the parser" live sanitize={sanitize} />);
    });
    const row = document.querySelector<HTMLElement>("[data-reasoning-live]");
    expect(row?.textContent).toContain("Reasoning");
    const trigger = row?.querySelector<HTMLElement>('[data-action="toggle-reasoning"]');
    expect(trigger?.getAttribute("aria-expanded")).toBe("true");
    const body = row?.querySelector<HTMLElement>("[data-reasoning-body]");
    expect(body?.textContent).toContain("weighing the parser");
    await act(async () => root.unmount());
  });
});
