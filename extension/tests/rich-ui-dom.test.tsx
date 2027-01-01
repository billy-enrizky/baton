import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { RichUiBlock } from "../src/workspace/RichUiBlock";
import type { UiSpec } from "../src/workspace/uiModel";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "https://example.test",
  pretendToBeVisual: true,
});
const previousDescriptors = new Map<string, PropertyDescriptor | undefined>();
function setGlobal(key: string, value: unknown) {
  if (!previousDescriptors.has(key)) {
    previousDescriptors.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
  }
  Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
}
setGlobal("window", dom.window);
setGlobal("document", dom.window.document);
setGlobal("navigator", dom.window.navigator);
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
  configurable: true,
  writable: true,
  value: true,
});

afterAll(() => {
  for (const [key, descriptor] of previousDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else delete (globalThis as Record<string, unknown>)[key];
  }
});

let root: Root | null = null;
let container: HTMLDivElement | null = null;

beforeEach(() => {
  container = dom.window.document.createElement("div");
  dom.window.document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount();
    });
  }
  container?.remove();
  root = null;
  container = null;
});

const spec: UiSpec = {
  title: "Next steps",
  blocks: [
    {
      type: "buttons",
      title: "",
      items: [
        { label: "Open docs", action: "url", value: "https://example.test/docs" },
        { label: "Copy snippet", action: "copy", value: "bun test" },
      ],
    },
  ],
};

describe("rich ui button spinners", () => {
  test("an async button shows a spinner until its open request settles", async () => {
    let finish: (value: boolean) => void = () => {};
    const opened = new Promise<boolean>((resolve) => {
      finish = resolve;
    });
    await act(async () => {
      root!.render(
        <RichUiBlock
          spec={spec}
          source="{}"
          onOpenUrl={() => opened}
        />,
      );
    });
    const buttons = container!.querySelectorAll<HTMLButtonElement>(".rich-button");
    expect(buttons.length).toBe(2);
    await act(async () => {
      buttons[0]?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(buttons[0]?.getAttribute("aria-busy")).toBe("true");
    expect(buttons[0]?.querySelector("[data-spinner]")).not.toBeNull();
    expect(buttons[0]?.textContent).toContain("Open docs");
    expect(buttons[1]?.disabled).toBe(true);
    await act(async () => {
      finish(true);
      await opened;
    });
    expect(buttons[0]?.getAttribute("aria-busy")).toBeNull();
    expect(buttons[0]?.querySelector("[data-spinner]")).toBeNull();
    expect(container!.querySelector("[data-rich-notice]")?.textContent).toBe(
      "Opened in a new tab",
    );
  });

  test("a copy button shows a spinner until the clipboard write settles", async () => {
    let finish: () => void = () => {};
    const copied = new Promise<void>((resolve) => {
      finish = resolve;
    });
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: { writeText: () => copied },
    });
    await act(async () => {
      root!.render(<RichUiBlock spec={spec} source="{}" />);
    });
    const buttons = container!.querySelectorAll<HTMLButtonElement>(".rich-button");
    await act(async () => {
      buttons[1]?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(buttons[1]?.getAttribute("aria-busy")).toBe("true");
    expect(buttons[1]?.querySelector("[data-spinner]")).not.toBeNull();
    await act(async () => {
      finish();
      await copied;
    });
    expect(buttons[1]?.getAttribute("aria-busy")).toBeNull();
    expect(container!.querySelector("[data-rich-notice]")?.textContent).toBe("Copied");
  });

  test("a failed open request shows the plain error and Try again replays the stored action", async () => {
    let attempts = 0;
    await act(async () => {
      root!.render(
        <RichUiBlock
          spec={spec}
          source="{}"
          onOpenUrl={() => {
            attempts += 1;
            if (attempts === 1) {
              return {
                ok: false,
                message: "Baton Helper is not responding.",
                retry: () => {
                  attempts += 1;
                  return true;
                },
              };
            }
            return true;
          }}
        />,
      );
    });
    const buttons = container!.querySelectorAll<HTMLButtonElement>(".rich-button");
    await act(async () => {
      buttons[0]?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    const notice = container!.querySelector("[data-rich-notice]");
    expect(notice?.textContent).toContain("Baton Helper is not responding.");
    expect(notice?.getAttribute("data-tone")).toBe("error");
    const retry = container!.querySelector<HTMLButtonElement>(
      '[data-action="retry-rich-url"]',
    );
    expect(retry).not.toBeNull();
    await act(async () => {
      retry?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(attempts).toBe(2);
    expect(container!.querySelector("[data-rich-notice]")?.textContent).toBe(
      "Opened in a new tab",
    );
    expect(container!.querySelector('[data-action="retry-rich-url"]')).toBeNull();
  });
});
