import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { BootSurface } from "../src/workspace/BootSurface";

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

describe("boot surface DOM", () => {
  test("paints one busy spinner with plain copy and no jargon", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<BootSurface />);
    });
    const surface = document.querySelector<HTMLElement>("[data-boot-surface]");
    expect(surface).not.toBeNull();
    const status = surface?.querySelector<HTMLElement>('[role="status"]');
    expect(status?.getAttribute("aria-busy")).toBe("true");
    expect(status?.querySelector("[data-spinner]")).not.toBeNull();
    const text = surface?.textContent ?? "";
    expect(text).toContain("Starting Baton");
    for (const jargon of [/native host/i, /serve\.sock/i, /broker/i, /timed out/i]) {
      expect(jargon.test(text)).toBe(false);
    }
    await act(async () => root.unmount());
  });
});
