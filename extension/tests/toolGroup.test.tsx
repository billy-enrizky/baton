import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ToolCallRow, ToolGroupRow } from "../src/workspace/ToolGroupRow";
import {
  groupToolMessages,
  parseToolMessage,
  toolGroupSummary,
  type ToolGroup,
  type TranscriptItem,
} from "../src/workspace/toolGroupModel";
import type { Message } from "../src/workspace/catalog";

function groupAt(items: TranscriptItem[], index: number): ToolGroup {
  const item = items[index];
  if (!item || item.kind !== "tool-group") throw new Error("expected a tool group");
  return item.group;
}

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

function toolMessage(id: number, turn: number, text: string): Message {
  return {
    id,
    turn,
    role: "tool",
    provider: "codex",
    model: null,
    text,
    created_at: "2026-12-26T00:00:00.000Z",
  };
}

describe("tool group model", () => {
  test("parses a shell row as Terminal with its status and detail", () => {
    const parts = parseToolMessage('✓ shell /bin/zsh -c "pwd && printf hello"');
    expect(parts.marker).toBe("✓");
    expect(parts.status).toBe("done");
    expect(parts.tool).toBe("shell");
    expect(parts.displayName).toBe("Terminal");
    expect(parts.detail).toBe('/bin/zsh -c "pwd && printf hello"');
    expect(parts.preview).toBe('/bin/zsh -c "pwd && printf hello"');
  });

  test("keeps the stored failure tail and other harness tool names", () => {
    const failed = parseToolMessage("✗ shell cargo test | error: boom");
    expect(failed.status).toBe("failed");
    expect(failed.detail).toBe("cargo test | error: boom");
    const claude = parseToolMessage("✓ Bash npm test");
    expect(claude.displayName).toBe("Bash");
    expect(claude.status).toBe("done");
  });

  test("reads declined and stopped rows and a markerless legacy row", () => {
    expect(parseToolMessage("⊘ shell rm -rf build").status).toBe("declined");
    const stopped = parseToolMessage("■ bash sleep 99 (stopped)");
    expect(stopped.status).toBe("stopped");
    expect(stopped.marker).toBe("■");
    expect(stopped.detail).toBe("sleep 99 (stopped)");
    const legacy = parseToolMessage("Reading 1 file, editing 2 files");
    expect(legacy.marker).toBe("•");
    expect(legacy.status).toBe("stopped");
    expect(legacy.tool).toBe("Reading");
    expect(legacy.detail).toBe("1 file, editing 2 files");
  });

  test("collapses a multiline detail for the one-line preview only", () => {
    const parts = parseToolMessage("✓ shell cd /repo\nprintf 'a  b'\nls");
    expect(parts.detail).toBe("cd /repo\nprintf 'a  b'\nls");
    expect(parts.preview).toBe("cd /repo printf 'a b' ls");
  });

  test("groups consecutive tool rows of one turn and breaks on any other row", () => {
    const items = groupToolMessages([
      { kind: "message", message: { ...toolMessage(1, 1, "✓ shell one"), role: "user" } },
      { kind: "message", message: toolMessage(2, 1, "✓ shell two") },
      { kind: "message", message: toolMessage(3, 1, "✗ shell three") },
      { kind: "message", message: { ...toolMessage(4, 1, "answer"), role: "assistant" } },
      { kind: "message", message: toolMessage(5, 1, "✓ shell four") },
      { kind: "message", message: toolMessage(6, 2, "✓ shell five") },
    ]);
    expect(items.map((item) => item.kind)).toEqual([
      "message",
      "tool-group",
      "message",
      "tool-group",
      "tool-group",
    ]);
    expect(groupAt(items, 1).calls.map((call) => call.message.id)).toEqual([2, 3]);
    expect(groupAt(items, 1).turn).toBe(1);
  });

  test("summarizes the run with its count, first call, and failures", () => {
    const items = groupToolMessages([
      { kind: "message", message: toolMessage(1, 1, '✓ shell /bin/zsh -c "grep -n foo"') },
      { kind: "message", message: toolMessage(2, 1, "✗ shell cargo test") },
    ]);
    const summary = toolGroupSummary(groupAt(items, 0));
    expect(summary.countLabel).toBe("2 tool calls");
    expect(summary.tool).toBe("Terminal");
    expect(summary.preview).toBe('/bin/zsh -c "grep -n foo"');
    expect(summary.failed).toBe(1);
    const single = groupToolMessages([
      { kind: "message", message: toolMessage(3, 1, "✓ read src/lib.rs") },
    ]);
    expect(toolGroupSummary(groupAt(single, 0)).countLabel).toBe("1 tool call");
  });
});

describe("tool group rows", () => {
  test("a group is collapsed by default and opens on click", async () => {
    const root = createRoot(document.getElementById("root")!);
    const items = groupToolMessages([
      { kind: "message", message: toolMessage(11, 1, '✓ shell /bin/zsh -c "pwd && printf hello"') },
      { kind: "message", message: toolMessage(12, 1, "✗ shell cargo test | error: boom") },
    ]);
    await act(async () => {
      root.render(<ToolGroupRow group={groupAt(items, 0)} expanded={false} onToggle={() => {}} />);
    });
    const row = document.querySelector<HTMLElement>("[data-tool-group]");
    expect(row?.textContent).toContain("2 tool calls");
    expect(row?.textContent).toContain("Terminal");
    expect(row?.textContent).toContain('pwd && printf hello');
    expect(row?.textContent).toContain("Ctrl+T");
    expect(row?.textContent).toContain("1 failed");
    const trigger = row?.querySelector<HTMLElement>('[data-action="toggle-tool-group"]');
    expect(trigger?.getAttribute("aria-expanded")).toBe("false");
    expect(row?.querySelector("[data-tool-group-body]")).toBeNull();
    expect(row?.querySelector("[data-tool-call]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("an open group lists collapsed calls and a call opens its wrapped box", async () => {
    const root = createRoot(document.getElementById("root")!);
    const items = groupToolMessages([
      { kind: "message", message: toolMessage(21, 1, '✓ shell /bin/zsh -c "pwd && printf hello"') },
      { kind: "message", message: toolMessage(22, 1, "✗ shell cargo test | error: boom") },
    ]);
    await act(async () => {
      root.render(<ToolGroupRow group={groupAt(items, 0)} expanded onToggle={() => {}} />);
    });
    const calls = document.querySelectorAll<HTMLElement>("[data-tool-call]");
    expect(calls.length).toBe(2);
    const first = calls[0];
    if (!first) throw new Error("expected a tool call row");
    const trigger = first.querySelector<HTMLElement>('[data-action="toggle-tool-call"]');
    expect(trigger?.getAttribute("aria-expanded")).toBe("false");
    expect(first.querySelector("[data-tool-call-body]")).toBeNull();
    expect(first.textContent).toContain("✓");
    expect(first.textContent).toContain("Terminal");
    expect(first.textContent).toContain('pwd && printf hello');
    expect(first.textContent).toContain("Completed.");
    await act(async () => {
      trigger?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(trigger?.getAttribute("aria-expanded")).toBe("true");
    const body = first.querySelector<HTMLElement>("[data-tool-call-body]");
    expect(body?.textContent).toBe('/bin/zsh -c "pwd && printf hello"');
    expect(first.querySelector(".tool-call__status")?.textContent).toBe("Completed");
    await act(async () => {
      trigger?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(first.querySelector("[data-tool-call-body]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("a failed call shows the Failed word and the full failure detail", async () => {
    const root = createRoot(document.getElementById("root")!);
    const parts = parseToolMessage("✗ shell cargo test | error: boom");
    await act(async () => {
      root.render(<ToolCallRow messageId={31} parts={parts} defaultOpen />);
    });
    const row = document.querySelector<HTMLElement>("[data-tool-call]");
    expect(row?.getAttribute("data-tool-status")).toBe("failed");
    expect(row?.querySelector(".tool-call__status")?.textContent).toBe("Failed");
    expect(row?.querySelector("[data-tool-call-body]")?.textContent).toBe(
      "cargo test | error: boom",
    );
    await act(async () => root.unmount());
  });
});
