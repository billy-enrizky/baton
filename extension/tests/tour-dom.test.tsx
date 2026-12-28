import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Tour } from "../src/workspace/Tour";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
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
  dom.window.document.querySelector("[data-composer-card]")?.remove();
});

async function renderTour(step: number, onStep: (index: number) => void, onDone: () => void) {
  await act(async () => {
    root!.render(createElement(Tour, { step, onStep, onDone }));
  });
}

async function key(keyName: string, options: KeyboardEventInit = {}) {
  await act(async () => {
    dom.window.dispatchEvent(
      new dom.window.KeyboardEvent("keydown", {
        key: keyName,
        bubbles: true,
        cancelable: true,
        ...options,
      }),
    );
  });
}

describe("first-run tour overlay", () => {
  test("moves between steps, shows Done on the last step, and closes", async () => {
    const steps: number[] = [];
    let done = 0;
    await renderTour(0, (index) => steps.push(index), () => (done += 1));
    expect(document.querySelector("[data-tour]")?.getAttribute("data-tour-step")).toBe("composer");
    expect(document.querySelector(".tour__progress")?.textContent).toBe("1 of 5");
    expect(document.querySelector('[data-action="tour-back"]')).toBeNull();
    expect(document.querySelector('[data-action="tour-next"]')?.textContent).toBe("Next");

    await act(async () => {
      document
        .querySelector<HTMLButtonElement>('[data-action="tour-next"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(steps).toEqual([1]);

    await renderTour(1, (index) => steps.push(index), () => (done += 1));
    expect(document.querySelector('[data-action="tour-back"]')).not.toBeNull();
    await act(async () => {
      document
        .querySelector<HTMLButtonElement>('[data-action="tour-back"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(steps).toEqual([1, 0]);

    await renderTour(4, (index) => steps.push(index), () => (done += 1));
    expect(document.querySelector(".tour__progress")?.textContent).toBe("5 of 5");
    expect(document.querySelector('[data-action="tour-next"]')?.textContent).toBe("Done");
    await act(async () => {
      document
        .querySelector<HTMLButtonElement>('[data-action="tour-next"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(done).toBe(1);

    await key("ArrowRight");
    expect(done).toBe(2);
    await key("Escape");
    expect(done).toBe(3);
    await act(async () => {
      document
        .querySelector<HTMLButtonElement>('[data-action="tour-skip"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(done).toBe(4);
  });

  test("spotlights a target and dims the page when a step has no target", async () => {
    const target = dom.window.document.createElement("div");
    target.setAttribute("data-composer-card", "");
    Object.defineProperty(target, "getBoundingClientRect", {
      value: () => ({
        top: 100,
        left: 200,
        width: 300,
        height: 80,
        right: 500,
        bottom: 180,
        x: 200,
        y: 100,
        toJSON: () => undefined,
      }),
    });
    dom.window.document.body.append(target);
    await renderTour(0, () => undefined, () => undefined);
    const spot = document.querySelector<HTMLElement>("[data-tour-spot]");
    expect(spot).not.toBeNull();
    expect(spot?.style.top).toBe("94px");
    expect(spot?.style.left).toBe("194px");
    expect(spot?.style.width).toBe("312px");
    expect(spot?.style.height).toBe("92px");
    expect(document.querySelector("[data-tour-scrim]")?.getAttribute("data-dim")).toBe("false");

    await renderTour(4, () => undefined, () => undefined);
    expect(document.querySelector("[data-tour-spot]")).toBeNull();
    expect(document.querySelector("[data-tour-scrim]")?.getAttribute("data-dim")).toBe("true");
  });

  test("keeps Tab inside the tour bubble and moves with the arrow keys", async () => {
    const steps: number[] = [];
    await renderTour(0, (index) => steps.push(index), () => undefined);
    const bubble = document.querySelector<HTMLElement>("[data-tour-bubble]");
    const skip = document.querySelector<HTMLButtonElement>('[data-action="tour-skip"]');
    const next = document.querySelector<HTMLButtonElement>('[data-action="tour-next"]');
    expect(document.activeElement).toBe(bubble);

    await key("Tab");
    expect(document.activeElement).toBe(skip);
    next?.focus();
    await key("Tab");
    expect(document.activeElement).toBe(skip);
    await key("Tab", { shiftKey: true });
    expect(document.activeElement).toBe(next);

    next?.focus();
    await key("ArrowRight");
    expect(steps).toEqual([1]);
    await renderTour(1, (index) => steps.push(index), () => undefined);
    await key("ArrowLeft");
    expect(steps).toEqual([1, 0]);
  });
});
