import { describe, expect, test } from "bun:test";
import {
  UI_MAX_BLOCKS,
  UI_MAX_ITEMS,
  parseUiSpec,
  sliderLabelAt,
  sliderPercent,
  sliderValueText,
  uiBlockSummary,
} from "../src/workspace/uiModel";

const spec = (input: unknown) => parseUiSpec(JSON.stringify(input));

describe("ui spec parsing", () => {
  test("reads a single block object or a blocks list", () => {
    const single = spec({ type: "checklist", title: "Launch tasks", items: ["QA pass", { label: "Notes", done: true }] });
    expect(single?.blocks).toHaveLength(1);
    expect(single?.blocks[0]).toEqual({
      type: "checklist",
      title: "Launch tasks",
      items: [
        { label: "QA pass", done: false },
        { label: "Notes", done: true },
      ],
    });
    const list = spec({
      title: "Comparison",
      blocks: [
        { type: "stats", items: [{ label: "Seattle", value: "53°F", hint: "Fog then sun" }] },
        { type: "progress", segments: [{ label: "Sun", value: 3 }, { label: "Cloud", value: 1 }] },
      ],
    });
    expect(list?.title).toBe("Comparison");
    expect(list?.blocks.map((block) => block.type)).toEqual(["stats", "progress"]);
  });

  test("accepts the common aliases and falls back to the info callout tone", () => {
    const parsed = spec({
      blocks: [
        { type: "todo", items: ["one"] },
        { type: "breakdown", segments: [{ label: "A", value: 1 }] },
        { type: "range", min: 0, max: 10, value: 5 },
        { type: "actions", items: [{ label: "Go", prompt: "do it" }] },
        { type: "callout", tone: "loud", text: "hello" },
      ],
    });
    expect(parsed?.blocks.map((block) => block.type)).toEqual([
      "checklist",
      "progress",
      "slider",
      "buttons",
      "callout",
    ]);
    const callout = parsed?.blocks[4];
    expect(callout?.type === "callout" ? callout.tone : "").toBe("info");
  });

  test("clamps slider values, sorts labels, and fills a default step", () => {
    const parsed = spec({
      type: "slider",
      title: "Simulated date",
      min: 0,
      max: 364,
      value: 999,
      labels: [
        { at: 171, text: "June 21" },
        { at: 0, text: "January 1" },
      ],
    });
    const slider = parsed?.blocks[0];
    if (!slider || slider.type !== "slider") throw new Error("expected slider");
    expect(slider.value).toBe(364);
    expect(slider.step).toBe(1);
    expect(slider.labels.map((label) => label.text)).toEqual(["January 1", "June 21"]);
    expect(slider.label).toBe("Simulated date");
    expect(sliderValueText(slider, 171)).toBe("June 21");
    expect(sliderValueText(slider, 10)).toBe("January 1");
    expect(sliderPercent(slider, 182)).toBeCloseTo(50, 1);
  });

  test("drops invalid sliders and buttons without a safe action", () => {
    expect(spec({ type: "slider", min: 5, max: 5 })).toBeNull();
    expect(spec({ type: "buttons", items: [{ label: "Bad", url: "javascript:alert(1)" }] })).toBeNull();
    const buttons = spec({
      type: "buttons",
      items: [
        { label: "Open", url: "https://example.com/results" },
        { label: "Explain", prompt: "Explain this" },
        { label: "Copy", copy: "text" },
        { label: "Ignored", url: "data:text/html,x" },
      ],
    });
    const block = buttons?.blocks[0];
    if (!block || block.type !== "buttons") throw new Error("expected buttons");
    expect(block.items.map((item) => item.action)).toEqual(["url", "prompt", "copy"]);
    expect(block.items[0]?.value).toBe("https://example.com/results");
  });

  test("bounds blocks, items, and string lengths", () => {
    const items = Array.from({ length: 40 }, (_, index) => `item ${index}`);
    const parsed = spec({ type: "checklist", items });
    const block = parsed?.blocks[0];
    expect(block?.type === "checklist" ? block.items.length : 0).toBe(UI_MAX_ITEMS);
    const blocks = Array.from({ length: 10 }, () => ({ type: "checklist", items: ["x"] }));
    expect(spec({ blocks })?.blocks.length).toBe(UI_MAX_BLOCKS);
    const long = spec({ type: "stats", items: [{ label: "x".repeat(100), value: "1" }] });
    const stat = long?.blocks[0];
    expect(stat?.type === "stats" ? (stat.items[0]?.label.length ?? 0) <= 40 : false).toBe(true);
  });

  test("summarizes blocks for the checklist and progress heads", () => {
    const parsed = spec({
      blocks: [
        { type: "checklist", items: ["a", { label: "b", done: true }] },
        { type: "progress", segments: [{ label: "x", value: 1 }, { label: "y", value: 3 }] },
      ],
    });
    if (!parsed) throw new Error("expected spec");
    expect(uiBlockSummary(parsed.blocks[0]!)).toBe("1 of 2 done");
    expect(uiBlockSummary(parsed.blocks[1]!)).toBe("2 parts, total 4");
  });

  test("sliderLabelAt falls back to the first label and ignores later ones", () => {
    const labels = [
      { at: 0, text: "Start" },
      { at: 10, text: "Middle" },
    ];
    expect(sliderLabelAt(labels, -5)).toBe("Start");
    expect(sliderLabelAt(labels, 12)).toBe("Middle");
    expect(sliderLabelAt([], 3)).toBe("");
  });
});
