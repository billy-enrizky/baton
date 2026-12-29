import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ReplyQuoteChip, ReplyStrip } from "../src/workspace/ReplyStrip";
import type { ReplyTarget } from "../src/workspace/replyQuote";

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

const agentTarget: ReplyTarget = {
  id: "reply-1",
  messageId: "7",
  author: "agent",
  label: "Codex",
  excerpt: "Updated the cards.\nSecond line",
};

describe("reply strip DOM", () => {
  test("names the replied message, shows its first line, and cancels", async () => {
    let cancelled = 0;
    const revealed: boolean[] = [];
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <ReplyStrip
          target={agentTarget}
          available
          onReveal={(fromKeyboard) => {
            revealed.push(fromKeyboard);
          }}
          onCancel={() => {
            cancelled += 1;
          }}
        />,
      );
    });
    const strip = document.querySelector<HTMLElement>("[data-reply-strip]");
    expect(strip?.getAttribute("aria-label")).toBe("Replying to Codex");
    expect(strip?.textContent).toContain("Replying to Codex");
    expect(strip?.textContent).toContain("Updated the cards.");
    expect(strip?.textContent).not.toContain("Second line");
    const reveal = document.querySelector<HTMLElement>('[data-action="reveal-reply-target"]');
    expect(reveal?.getAttribute("aria-label")).toBe("Show the original message: Updated the cards.");
    await act(async () => {
      reveal?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, detail: 1 }));
    });
    expect(revealed).toEqual([false]);
    await act(async () => {
      reveal?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, detail: 0 }));
    });
    expect(revealed).toEqual([false, true]);
    await act(async () => {
      document
        .querySelector<HTMLElement>('[data-action="cancel-reply"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(cancelled).toBe(1);
    await act(async () => root.unmount());
  });

  test("a user reply says so and an unavailable message offers no jump", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <ReplyStrip
          target={{ ...agentTarget, author: "user", label: null, excerpt: "My earlier words" }}
          available={false}
          onReveal={() => {}}
          onCancel={() => {}}
        />,
      );
    });
    const strip = document.querySelector<HTMLElement>("[data-reply-strip]");
    expect(strip?.textContent).toContain("Replying to your message");
    expect(strip?.textContent).toContain("Message unavailable");
    expect(strip?.textContent).toContain("My earlier words");
    expect(document.querySelector('[data-action="reveal-reply-target"]')).toBeNull();
    expect(document.querySelector("[data-reply-unavailable]")).not.toBeNull();
    await act(async () => root.unmount());
  });
});

describe("reply quote chip DOM", () => {
  test("shows the replied-to label and the quote's first line with the full excerpt in its title", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <ReplyQuoteChip
          quote={{
            author: "agent",
            label: "Claude Code",
            excerpt: "First line.\nSecond line.",
            rest: "Why?",
          }}
        />,
      );
    });
    const chip = document.querySelector<HTMLElement>("[data-reply-quote]");
    expect(chip?.textContent).toContain("Replied to Claude Code");
    expect(chip?.textContent).toContain("First line.");
    expect(chip?.textContent).not.toContain("Second line.");
    expect(chip?.getAttribute("title")).toBe("First line.\nSecond line.");
    await act(async () => root.unmount());
  });
});
