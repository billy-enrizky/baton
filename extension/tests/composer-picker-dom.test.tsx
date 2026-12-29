import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ComposerPicker } from "../src/workspace/ComposerPicker";
import type { Harness, HarnessProfile } from "../src/workspace/catalog";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "https://example.test",
  pretendToBeVisual: true,
});
// React's legacy input polyfill calls attachEvent/detachEvent on focus when
// react-dom loaded before jsdom owned globalThis; stub them so focusing the
// search input stays quiet in this jsdom-only test.
Object.assign(dom.window.HTMLElement.prototype, {
  attachEvent() {},
  detachEvent() {},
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

const harness: Harness = {
  id: "claude",
  name: "Claude Code",
  kind: "builtin",
  binary: "claude",
  model: null,
  auth: {
    mode: "api",
    description: "",
    api_key_present: false,
    api_recipe_ready: false,
    vendor_login: false,
    api_key: false,
    custom_base_url: false,
  },
  effort: { supported: false, kind: "", values: [] },
};

const profile: HarnessProfile = {
  name: "default",
  active: true,
  status: "ready",
  cooldown_until: null,
  mode: "api",
  description: "Default profile",
  model: "",
  codex_profile: null,
  api_key_present: false,
};

function render(props: Partial<Parameters<typeof ComposerPicker>[0]> = {}) {
  return (
    <ComposerPicker
      harnesses={[harness]}
      harness="claude"
      profiles={[profile]}
      profile="default"
      model=""
      models={[]}
      effort=""
      efforts={[]}
      effortSupported={false}
      onHarness={() => {}}
      onProfile={() => {}}
      onModel={() => {}}
      onEffort={() => {}}
      {...props}
    />
  );
}

async function click(element: Element | null) {
  await act(async () => {
    element?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
  });
}

describe("composer picker loading spinners", () => {
  test("the trigger shows a spinner while models load", async () => {
    await act(async () => {
      root!.render(render({ modelsLoading: true }));
    });
    const trigger = container!.querySelector<HTMLButtonElement>(
      '[data-action="open-composer-picker"]',
    );
    expect(trigger?.getAttribute("aria-busy")).toBe("true");
    expect(trigger?.querySelector("[data-spinner]")).not.toBeNull();
  });

  test("the open picker shows a loading row in the model column", async () => {
    await act(async () => {
      root!.render(render({ modelsLoading: true }));
    });
    await click(container!.querySelector('[data-action="open-composer-picker"]'));
    const dialog = container!.querySelector("[data-composer-picker]");
    expect(dialog).not.toBeNull();
    const loading = dialog?.querySelector(".composer-picker__models .loading-line");
    expect(loading?.getAttribute("aria-busy")).toBe("true");
    expect(loading?.querySelector("[data-spinner]")).not.toBeNull();
    expect(loading?.textContent).toContain("Loading models...");
  });

  test("a profile switch announces itself and blocks the other profile rows", async () => {
    await act(async () => {
      root!.render(render({ profileBusy: true }));
    });
    await click(container!.querySelector('[data-action="open-composer-picker"]'));
    const meta = container!.querySelector(".composer-picker__profiles .composer-picker__col-meta");
    expect(meta?.getAttribute("aria-busy")).toBe("true");
    expect(meta?.textContent).toContain("Switching...");
    expect(meta?.querySelector("[data-spinner]")).not.toBeNull();
    const row = container!.querySelector('[data-picker-profile="default"]');
    expect(row?.getAttribute("aria-disabled")).toBe("true");
  });

  test("an empty profile list shows a loading row while profiles load", async () => {
    await act(async () => {
      root!.render(render({ profiles: [], profilesLoading: true }));
    });
    await click(container!.querySelector('[data-action="open-composer-picker"]'));
    const empty = container!.querySelector(".composer-picker__profiles .composer-picker__empty");
    expect(empty?.getAttribute("aria-busy")).toBe("true");
    expect(empty?.querySelector("[data-spinner]")).not.toBeNull();
    expect(empty?.textContent).toContain("Loading profiles...");
  });
});
