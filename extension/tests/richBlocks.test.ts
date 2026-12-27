import { describe, expect, test } from "bun:test";
import { richBlockKind, splitRichBlocks } from "../src/workspace/richBlocks";

const chart = (values: number[]) =>
  JSON.stringify({
    type: "bar",
    title: "5K",
    categories: ["A", "B"],
    series: [{ name: "Time", values }],
  });

describe("rich block splitting", () => {
  test("pulls a valid chart fence out of surrounding prose", () => {
    const text = `Before\n\n\`\`\`chart\n${chart([1, 2])}\n\`\`\`\n\nAfter`;
    const segments = splitRichBlocks(text);
    expect(segments.map((segment) => segment.kind)).toEqual(["markdown", "chart", "markdown"]);
    const chartSegment = segments[1];
    if (chartSegment?.kind !== "chart") throw new Error("expected chart");
    expect(chartSegment.spec.categories).toEqual(["A", "B"]);
    expect(chartSegment.source).toContain('"type":"bar"');
    expect(segments[0]?.kind === "markdown" ? segments[0].text : "").toContain("Before");
    expect(segments[2]?.kind === "markdown" ? segments[2].text : "").toContain("After");
  });

  test("keeps an invalid chart body as Markdown so the code block survives", () => {
    const text = "```chart\nnot json\n```\n";
    const segments = splitRichBlocks(text);
    expect(segments).toEqual([{ kind: "markdown", text }]);
  });

  test("keeps a chart with a rejected type as Markdown", () => {
    const text = '```chart\n{"type":"radar","categories":["A"],"series":[{"values":[1]}]}\n```\n';
    expect(splitRichBlocks(text)[0]?.kind).toBe("markdown");
  });

  test("an unclosed rich fence with a valid spec still renders while streaming", () => {
    const text = `Intro\n\n\`\`\`ui\n{"blocks":[{"type":"checklist","items":["one"]}]}\n`;
    const segments = splitRichBlocks(text);
    expect(segments.map((segment) => segment.kind)).toEqual(["markdown", "ui"]);
  });

  test("leaves ordinary fenced code untouched and never reads a fence inside a quote", () => {
    const json = '```json\n{"type":"bar"}\n```\n';
    expect(splitRichBlocks(json)).toEqual([{ kind: "markdown", text: json }]);
    const quoted = "> ```chart\n> " + chart([1, 2]) + "\n> ```\n";
    expect(splitRichBlocks(quoted)).toEqual([{ kind: "markdown", text: quoted }]);
  });

  test("splits several rich blocks and their prose in order", () => {
    const text = [
      "One",
      "```chart",
      chart([1, 2]),
      "```",
      "Two",
      "```ui",
      '{"blocks":[{"type":"callout","text":"note"}]}',
      "```",
      "Three",
    ].join("\n");
    expect(splitRichBlocks(text).map((segment) => segment.kind)).toEqual([
      "markdown",
      "chart",
      "markdown",
      "ui",
      "markdown",
    ]);
  });

  test("recognizes fence language aliases and ignores unknown languages", () => {
    expect(richBlockKind("chart")).toBe("chart");
    expect(richBlockKind("baton-chart")).toBe("chart");
    expect(richBlockKind("ui")).toBe("ui");
    expect(richBlockKind("interactive")).toBe("ui");
    expect(richBlockKind("json")).toBeNull();
    expect(richBlockKind(null)).toBeNull();
  });
});
