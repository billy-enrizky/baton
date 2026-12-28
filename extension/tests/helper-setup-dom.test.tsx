import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { HelperSetup } from "../src/workspace/HelperSetup";
import { HELPER_RELEASES_URL } from "../src/workspace/helperInstall";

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

async function renderHelper(
  props: { detail?: string; checking?: boolean; onRetry?: () => void } = {},
) {
  await act(async () => {
    root!.render(
      createElement(HelperSetup, {
        detail: props.detail ?? "Specified native messaging host not found.",
        checking: props.checking ?? false,
        onRetry: props.onRetry ?? (() => undefined),
      }),
    );
  });
  await act(async () => {
    await Promise.resolve();
  });
}

async function click(element: Element | null) {
  if (!element) throw new Error("missing element to click");
  await act(async () => {
    (element as HTMLElement).click();
  });
}

describe("helper setup screen", () => {
  test("names the helper, offers the installer, and keeps the copy jargon free", async () => {
    await renderHelper();
    expect(document.querySelector("#helper-setup-heading")?.textContent).toBe(
      "Set up Baton Helper",
    );
    const download = document.querySelector<HTMLAnchorElement>(
      '[data-action="download-helper"]',
    );
    expect(download?.textContent).toBe("Download Baton Helper");
    expect(download?.getAttribute("href")?.startsWith(HELPER_RELEASES_URL)).toBe(true);
    const lead = document.querySelector(".helper-setup__lead")?.textContent ?? "";
    expect(lead).toBe("Baton needs a helper app on this computer.");
    const steps = Array.from(
      document.querySelectorAll("[data-helper-steps] li"),
      (item) => item.textContent ?? "",
    );
    expect(steps).toHaveLength(3);
    expect(steps[0]).toContain("Download the installer for");
    expect(steps[1]).toContain("choose Open anyway");
    expect(steps[1]).toContain("paste the command into Terminal");
    expect(steps[2]).toContain("This page connects on its own.");
    for (const jargon of [
      "native messaging host",
      "native host",
      "serve.sock",
      "baton serve",
      "broker",
    ]) {
      expect(`${lead} ${steps.join(" ")}`.toLowerCase()).not.toContain(jargon);
    }
  });

  test("names PowerShell and the Windows installer on Windows", async () => {
    const original = Object.getOwnPropertyDescriptor(dom.window.navigator, "userAgent");
    Object.defineProperty(dom.window.navigator, "userAgent", {
      configurable: true,
      value:
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/161.0.0.0 Safari/537.36",
    });
    try {
      await renderHelper();
      const steps = Array.from(
        document.querySelectorAll("[data-helper-steps] li"),
        (item) => item.textContent ?? "",
      );
      expect(steps[1]).toContain("Run anyway");
      expect(steps[1]).toContain("PowerShell");
      const command = document.querySelector("[data-helper-command] code")?.textContent ?? "";
      expect(command).toContain("install-helper.ps1");
      expect(command).toContain("-ExtensionId");
    } finally {
      if (original) {
        Object.defineProperty(dom.window.navigator, "userAgent", original);
      } else {
        delete (dom.window.navigator as unknown as Record<string, unknown>).userAgent;
      }
    }
  });

  test("offers a copyable one-line install command", async () => {
    const writes: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          writes.push(text);
        },
      },
    });
    await renderHelper();
    const command = document.querySelector("[data-helper-command] code")?.textContent ?? "";
    expect(command).toContain("install-helper.sh");
    expect(command).toContain("--extension-id");
    const copy = document.querySelector<HTMLButtonElement>(
      '[data-action="copy-helper-command"]',
    );
    expect(copy?.textContent).toBe("Copy install command");
    await click(copy);
    await act(async () => {
      await Promise.resolve();
    });
    expect(writes).toEqual([command]);
    expect(copy?.textContent).toBe("Copied");
  });

  test("keeps terminal setup and technical details collapsed behind disclosures", async () => {
    await renderHelper({ detail: "Error: native host timed out" });
    const terminal = document.querySelector<HTMLDetailsElement>("[data-helper-terminal]");
    const details = document.querySelector<HTMLDetailsElement>("[data-helper-details]");
    expect(terminal?.open).toBe(false);
    expect(details?.open).toBe(false);
    expect(terminal?.querySelector("summary")?.textContent).toBe("Terminal setup");
    expect(details?.querySelector("summary")?.textContent).toBe("Technical details");
    expect(terminal?.textContent).toContain("brew install billy-enrizky/baton/baton");
    expect(terminal?.textContent).toContain(
      "https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh",
    );
    expect(terminal?.textContent).toContain("--extension-id");
    expect(details?.querySelector("[data-helper-detail]")?.textContent).toBe(
      "Error: native host timed out",
    );
  });

  test("Try again calls the retry handler and Check shows the busy state", async () => {
    let retries = 0;
    await renderHelper({ checking: false, onRetry: () => (retries += 1) });
    const retry = document.querySelector<HTMLButtonElement>('[data-action="retry-helper"]');
    expect(retry?.textContent).toBe("Try again");
    await click(retry);
    expect(retries).toBe(1);

    await renderHelper({ checking: true, onRetry: () => (retries += 1) });
    const busy = document.querySelector<HTMLButtonElement>('[data-action="retry-helper"]');
    expect(busy?.textContent).toBe("Checking...");
    expect(busy?.disabled).toBe(true);
  });
});
