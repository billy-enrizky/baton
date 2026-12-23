import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { StrictMode, act } from "react";
import { createRoot } from "react-dom/client";
import { MessageBody } from "../src/workspace/MessageBody";
import { sanitize } from "./sanitize";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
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

describe("message body DOM controls", () => {
  test("StrictMode keeps the generated copy control live", async () => {
    const copied: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          copied.push(text);
        },
      },
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <StrictMode>
          <MessageBody text={"```rust\nfn main() {}\n```"} role="assistant" sanitize={sanitize} />
        </StrictMode>,
      );
    });
    const copy = document.querySelector<HTMLElement>(".code-block__copy");
    expect(copy).not.toBeNull();
    expect(copy?.textContent).toBe("Copy");
    await act(async () => {
      copy?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(copy?.textContent).toBe("Copied");
    expect(copied).toEqual(["fn main() {}"]);
    await act(async () => root.unmount());
  });

  test("a model-authored code-block class cannot become a control", async () => {
    const copied: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          copied.push(text);
        },
      },
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody
          text={'<div class="code-block"><span class="code-block__copy">Fake</span><pre><code>payload</code></pre></div>'}
          role="assistant"
          sanitize={sanitize}
        />,
      );
    });
    const fake = document.querySelector<HTMLElement>(".code-block__copy");
    expect(fake?.textContent).toBe("Fake");
    await act(async () => {
      fake?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
      fake?.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(fake?.textContent).toBe("Fake");
    expect(copied).toEqual([]);
    await act(async () => root.unmount());
  });
});
