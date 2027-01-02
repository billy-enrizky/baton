import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { RemoteAccessPanel } from "../src/workspace/RemoteAccessPanel";
import {
  INITIAL_REMOTE_ACCESS,
  beginRemoteAction,
  beginRemoteLoad,
  parseRemoteStatus,
  remoteAccessView,
  remoteActionFailed,
  remoteLoadFail,
  remoteLoadOk,
  type RemoteAccessState,
} from "../src/workspace/remoteAccess";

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

const calls: string[] = [];

async function renderPanel(state: RemoteAccessState = INITIAL_REMOTE_ACCESS) {
  calls.length = 0;
  await act(async () => {
    root!.render(
      createElement(RemoteAccessPanel, {
        view: remoteAccessView(state),
        onEnable: () => calls.push("enable"),
        onDisable: () => calls.push("disable"),
        onPair: () => calls.push("pair"),
        onRevoke: (id: string) => calls.push(`revoke:${id}`),
        onRetryLoad: () => calls.push("retry-load"),
        onRetryAction: () => calls.push("retry-action"),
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

const expires = () => new Date(Date.now() + 300_000).toISOString();

function onStatus(extra: Record<string, unknown> = {}) {
  return parseRemoteStatus({
    enabled: true,
    port: 7788,
    urls: ["http://192.168.1.42:7788"],
    host: "studio",
    version: "0.4.425",
    protocol: 1,
    code_expires_at: expires(),
    pairing_url:
      "baton://connect?url=http%3A%2F%2F192.168.1.42%3A7788&code=ABCD2345",
    code: "ABCD2345",
    devices: [
      {
        id: "grant-1",
        device: "iPhone",
        label: "mobile: iPhone",
        state: "active",
        scopes: ["read", "operate", "approve"],
        issued_at: "2027-01-02T12:00:00.000Z",
        expires_at: null,
        last_seen_at: null,
      },
    ],
    ...extra,
  });
}

function loaded(status = onStatus()): RemoteAccessState {
  const read = beginRemoteLoad(INITIAL_REMOTE_ACCESS);
  return remoteLoadOk(read.state, read.requestId, status);
}

describe("Remote access panel", () => {
  test("shows one Loading line with a spinner before the first status lands", async () => {
    const loading = beginRemoteLoad(INITIAL_REMOTE_ACCESS).state;
    await renderPanel(loading);
    const line = document.querySelector("[data-remote-loading]");
    expect(line?.textContent).toContain("Loading remote access...");
    expect(line?.querySelector("[data-spinner]")).not.toBeNull();
    expect(document.querySelector('[data-action="remote-enable"]')).toBeNull();
    expect(document.querySelector('[data-action="remote-disable"]')).toBeNull();
  });

  test("a failed status read stays inline with Try again", async () => {
    const read = beginRemoteLoad(INITIAL_REMOTE_ACCESS);
    const failed = remoteLoadFail(read.state, read.requestId, "native host timed out");
    await renderPanel(failed);
    const block = document.querySelector("[data-remote-load-error]");
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    expect(block?.textContent).not.toContain("native host timed out");
    await click(document.querySelector('[data-action="retry-remote-load"]'));
    expect(calls).toEqual(["retry-load"]);
  });

  test("off state shows the plain invitation and one Turn on button", async () => {
    await renderPanel(loaded(parseRemoteStatus({ enabled: false })));
    const panel = document.querySelector("[data-remote-access]");
    expect(panel?.getAttribute("data-remote-state")).toBe("off");
    expect(
      document.querySelector("[data-remote-off-copy]")?.textContent,
    ).toBe("Control this computer from the Baton mobile app on the same Wi-Fi.");
    const enable = document.querySelector<HTMLButtonElement>(
      '[data-action="remote-enable"]',
    );
    expect(enable?.textContent).toBe("Turn on remote access");
    expect(enable?.disabled).toBe(false);
    expect(enable?.getAttribute("aria-busy")).toBeNull();
    await click(enable);
    expect(calls).toEqual(["enable"]);
  });

  test("the enable action spins, disables, and drops a second click", async () => {
    const state = loaded(parseRemoteStatus({ enabled: false }));
    const enable = beginRemoteAction(state, "enable");
    await renderPanel(enable.state);
    const button = document.querySelector<HTMLButtonElement>(
      '[data-action="remote-enable"]',
    );
    expect(button?.disabled).toBe(true);
    expect(button?.getAttribute("aria-busy")).toBe("true");
    expect(button?.textContent).toContain("Turning on...");
    expect(button?.querySelector("[data-spinner]")).not.toBeNull();
    await click(button);
    expect(calls).toEqual([]);
  });

  test("on state draws the QR, code, link, New code, Turn off, and phones", async () => {
    await renderPanel(loaded());
    const panel = document.querySelector("[data-remote-access]");
    expect(panel?.getAttribute("data-remote-state")).toBe("on");
    const qr = document.querySelector("[data-remote-qr]");
    expect(qr?.getAttribute("role")).toBe("img");
    expect(qr?.getAttribute("aria-label")).toBe("Pairing QR code");
    expect(qr?.querySelector("path")?.getAttribute("d")?.length ?? 0).toBeGreaterThan(100);
    expect(document.querySelector("[data-remote-code]")?.textContent).toBe("ABCD2345");
    expect(document.querySelector("[data-remote-link]")?.textContent).toContain(
      "baton://connect?url=",
    );
    expect(document.querySelector("[data-remote-code-expiry]")?.textContent).toContain(
      "Code expires in",
    );
    expect(document.querySelector('[data-action="remote-copy-code"]')?.textContent).toBe(
      "Copy code",
    );
    expect(document.querySelector('[data-action="remote-copy-link"]')?.textContent).toBe(
      "Copy link",
    );
    const pair = document.querySelector<HTMLButtonElement>('[data-action="remote-pair"]');
    expect(pair?.textContent).toBe("New code");
    const off = document.querySelector<HTMLButtonElement>('[data-action="remote-disable"]');
    expect(off?.textContent).toBe("Turn off remote access");
    await click(pair);
    await click(off);
    expect(calls).toEqual(["pair", "disable"]);
    expect(document.querySelectorAll("[data-remote-device]").length).toBe(1);
    const revoke = document.querySelector<HTMLButtonElement>('[data-action="remote-revoke"]');
    expect(revoke?.getAttribute("data-revoke-id")).toBe("grant-1");
    expect(revoke?.textContent).toBe("Revoke");
    expect(document.querySelector("[data-remote-device]")?.textContent).toContain("iPhone");
    await click(revoke);
    expect(calls).toEqual(["pair", "disable", "revoke:grant-1"]);
  });

  test("the revoke row spins while it is the running action", async () => {
    const state = loaded();
    const revoke = beginRemoteAction(state, "revoke", "grant-1");
    await renderPanel(revoke.state);
    const button = document.querySelector<HTMLButtonElement>('[data-action="remote-revoke"]');
    expect(button?.disabled).toBe(true);
    expect(button?.getAttribute("aria-busy")).toBe("true");
    expect(button?.textContent).toContain("Revoking...");
    expect(button?.querySelector("[data-spinner]")).not.toBeNull();
    expect(
      document.querySelector<HTMLButtonElement>('[data-action="remote-disable"]')
        ?.disabled,
    ).toBe(true);
    await click(button);
    expect(calls).toEqual([]);
  });

  test("an expired code hides the QR and offers Show new code", async () => {
    await renderPanel(
      loaded(onStatus({ code_expires_at: new Date(Date.now() - 1000).toISOString() })),
    );
    expect(document.querySelector("[data-remote-qr]")).toBeNull();
    expect(document.querySelector("[data-remote-code-expired]")?.textContent).toBe(
      "The code expired.",
    );
    const pair = document.querySelector<HTMLButtonElement>('[data-action="remote-pair"]');
    expect(pair?.textContent).toBe("Show new code");
    await click(pair);
    expect(calls).toEqual(["pair"]);
  });

  test("a status read without a code offers Show new code", async () => {
    await renderPanel(loaded(onStatus({ code: null, pairing_url: null, code_expires_at: null })));
    expect(document.querySelector("[data-remote-qr]")).toBeNull();
    expect(
      document.querySelector('[data-action="remote-pair"]')?.textContent,
    ).toBe("Show new code");
  });

  test("a failed action shows the plain error with Try again", async () => {
    const state = loaded();
    const revoke = beginRemoteAction(state, "revoke", "grant-1");
    const failed = remoteActionFailed(
      revoke.state,
      revoke.requestId!,
      "no paired device matches that id",
    );
    await renderPanel(failed);
    const block = document.querySelector("[data-remote-action-error]");
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("no paired device matches that id");
    expect(document.querySelector('[data-action="remote-revoke"]')?.hasAttribute("disabled")).toBe(
      false,
    );
    await click(document.querySelector('[data-action="retry-remote-action"]'));
    expect(calls).toEqual(["retry-action"]);
  });

  test("copy puts the code on the clipboard and confirms on the button", async () => {
    const written: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          written.push(text);
        },
      },
    });
    try {
      await renderPanel(loaded());
      await click(document.querySelector('[data-action="remote-copy-code"]'));
      expect(written).toEqual(["ABCD2345"]);
      expect(
        document.querySelector('[data-action="remote-copy-code"]')?.textContent,
      ).toBe("Copied");
      await click(document.querySelector('[data-action="remote-copy-link"]'));
      expect(written[1]).toContain("baton://connect?url=");
      expect(
        document.querySelector('[data-action="remote-copy-link"]')?.textContent,
      ).toBe("Copied");
    } finally {
      delete (dom.window.navigator as unknown as Record<string, unknown>).clipboard;
    }
  });
});
