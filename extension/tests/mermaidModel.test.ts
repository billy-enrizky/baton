import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import type { DiagramType } from "pele/lazy";
import {
  MERMAID_MAX_EDGES,
  MERMAID_LIMIT,
  MERMAID_MAX_SOURCE_CHARS,
  createMermaidEngine,
  mermaidErrorMessage,
  mermaidSourceProblem,
  sanitizeMermaidSvg,
} from "../src/workspace/mermaidModel";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test" });
const previous = { window: globalThis.window, document: globalThis.document };
Object.assign(globalThis, { window: dom.window, document: dom.window.document });
afterAll(() => Object.assign(globalThis, previous));

type MountCall = { container: HTMLElement; source: string; options: Record<string, unknown> };

function fakePele() {
  const loads: string[] = [];
  const mounts: MountCall[] = [];
  let forgets = 0;
  const module = {
    detectType: (text: string): DiagramType | null =>
      /^\s*flowchart\b/.test(text) ? "flowchart" : null,
    load: async (type: DiagramType | null) => {
      loads.push(String(type));
      return true;
    },
    forgetTextWidths: () => {
      forgets += 1;
    },
    mount: (container: HTMLElement, source: string, options: Record<string, unknown> = {}) => {
      mounts.push({ container, source, options });
      const onRender = options.onRender as
        | ((size: { width: number; height: number; type: string }) => void)
        | undefined;
      onRender?.({ width: 160, height: 90, type: "flowchart" });
      return { destroy: () => {} };
    },
  };
  return {
    module: module as unknown as typeof import("pele/lazy"),
    loads,
    mounts,
    forgets: () => forgets,
  };
}

describe("mermaid source bounds", () => {
  test("rejects empty and oversized sources", () => {
    expect(mermaidSourceProblem("   \n ")).toBe("The diagram is empty.");
    expect(mermaidSourceProblem("flowchart LR\n A --> B")).toBeNull();
    expect(mermaidSourceProblem("x".repeat(MERMAID_MAX_SOURCE_CHARS + 1))).toContain("too long");
  });

  test("turns unknown errors into a readable message", () => {
    expect(mermaidErrorMessage(new Error("Parse error on line 1"))).toBe("Parse error on line 1");
    expect(mermaidErrorMessage("broken")).toBe("broken");
    expect(mermaidErrorMessage(null)).toBe("The diagram could not be rendered.");
    expect(mermaidErrorMessage(new Error("   "))).toBe("The diagram could not be rendered.");
  });
});

describe("mermaid svg sanitizer", () => {
  test("keeps the diagram svg and drops active or remote content", () => {
    const node = sanitizeMermaidSvg(
      [
        '<svg xmlns="http://www.w3.org/2000/svg" class="pele pele-flowchart" viewBox="0 0 10 10">',
        '<a href="https://evil.test"><text>link</text></a>',
        '<image href="https://evil.test/pixel.png" />',
        '<foreignObject><div>html</div></foreignObject>',
        "<style>text { fill: red }</style>",
        "<script>alert(1)</script>",
        '<text data-keep="1">Prompt</text>',
        "</svg>",
      ].join(""),
    );
    const host = dom.window.document.createElement("div");
    host.append(node);
    expect(host.querySelector("svg")).not.toBeNull();
    expect(host.querySelector("text[data-keep='1']")?.textContent).toBe("Prompt");
    expect(host.querySelector("a")).toBeNull();
    expect(host.querySelector("image")).toBeNull();
    expect(host.querySelector("foreignObject")).toBeNull();
    expect(host.querySelector("style")).toBeNull();
    expect(host.querySelector("script")).toBeNull();
  });

  test("drops href and src attributes even on kept elements", () => {
    const node = sanitizeMermaidSvg(
      '<svg xmlns="http://www.w3.org/2000/svg"><rect href="https://evil.test" src="x" width="4" height="4" /></svg>',
    );
    const host = dom.window.document.createElement("div");
    host.append(node);
    const rect = host.querySelector("rect");
    expect(rect).not.toBeNull();
    expect(rect?.getAttribute("href")).toBeNull();
    expect(rect?.getAttribute("src")).toBeNull();
  });
});

describe("mermaid engine", () => {
  test("prepare rejects empty, oversized, and unknown diagrams before loading a type", async () => {
    const { module, loads } = fakePele();
    const engine = createMermaidEngine(async () => module);
    await expect(engine.prepare("   ")).rejects.toThrow("The diagram is empty.");
    await expect(engine.prepare("x".repeat(MERMAID_MAX_SOURCE_CHARS + 1))).rejects.toThrow(
      "too long",
    );
    await expect(engine.prepare("not a diagram")).rejects.toThrow("cannot draw");
    expect(loads).toEqual([]);
  });

  test("loads each diagram type once and forwards bounded mount options", async () => {
    const { module, loads, mounts } = fakePele();
    const engine = createMermaidEngine(async () => module);
    const first = await engine.prepare("flowchart LR\n  A --> B");
    await engine.prepare("flowchart TD\n  C --> D");
    expect(first.type).toBe("flowchart");
    expect(loads).toEqual(["flowchart"]);
    expect(engine.typeOf("flowchart LR")).toBe("flowchart");
    expect(engine.typeOf("not a diagram")).toBeNull();

    const sizes: unknown[] = [];
    const errors: string[] = [];
    const container = dom.window.document.createElement("div");
    const destroy = first.mount(container, "flowchart TD\n  C --> D", {
      idPrefix: "baton-mermaid-test",
      onRender: (size) => sizes.push(size),
      onError: (message) => errors.push(message),
    });
    destroy();
    const call = mounts[0];
    expect(call?.source).toBe("flowchart TD\n  C --> D");
    expect(call?.options.idPrefix).toBe("baton-mermaid-test");
    expect(call?.options.links).toBe(false);
    expect(call?.options.images).toBe(false);
    expect(call?.options.zoom).toBe(false);
    expect(call?.options.autoDirection).toBe(false);
    expect(call?.options.maxEdges).toBe(MERMAID_MAX_EDGES);
    expect(call?.options.limit).toBe(MERMAID_LIMIT);
    expect(typeof call?.options.sanitize).toBe("function");
    expect(sizes).toEqual([{ width: 160, height: 90, type: "flowchart" }]);
    const onError = call?.options.onError as ((error: unknown) => void) | undefined;
    onError?.(new Error("Parse error on line 1"));
    expect(errors).toEqual(["Parse error on line 1"]);
  });

  test("retries a failed type load and a failed module load", async () => {
    const { module } = fakePele();
    let typeAttempts = 0;
    const flakyType = Object.assign({}, module, {
      load: async () => {
        typeAttempts += 1;
        if (typeAttempts === 1) throw new Error("chunk failed");
        return true;
      },
    }) as unknown as typeof import("pele/lazy");
    const typeEngine = createMermaidEngine(async () => flakyType);
    await expect(typeEngine.prepare("flowchart LR")).rejects.toThrow("chunk failed");
    await expect(typeEngine.prepare("flowchart LR")).resolves.toBeDefined();
    expect(typeAttempts).toBe(2);

    let moduleAttempts = 0;
    const moduleEngine = createMermaidEngine(async () => {
      moduleAttempts += 1;
      if (moduleAttempts === 1) throw new Error("import failed");
      return module;
    });
    await expect(moduleEngine.prepare("flowchart LR")).rejects.toThrow("import failed");
    await expect(moduleEngine.prepare("flowchart LR")).resolves.toBeDefined();
    expect(moduleAttempts).toBe(2);
  });
});
