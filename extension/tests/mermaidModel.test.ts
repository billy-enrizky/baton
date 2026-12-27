import { afterAll, describe, expect, spyOn, test } from "bun:test";
import { JSDOM } from "jsdom";
import type { DiagramType } from "pele/lazy";
import {
  MERMAID_MAX_EDGES,
  MERMAID_LIMIT,
  MERMAID_MATH_CACHE_LIMIT,
  MERMAID_MAX_SOURCE_CHARS,
  createMermaidEngine,
  createMermaidMathResolver,
  mermaidErrorMessage,
  mermaidNeedsMath,
  mermaidSourceProblem,
  sanitizeMathMermaidSvg,
  sanitizeMermaidSvg,
  type MermaidKatex,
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

function fakeKatex(render?: (tex: string) => string) {
  const calls: { tex: string; options: unknown }[] = [];
  const katex: MermaidKatex = {
    renderToString(tex, options) {
      calls.push({ tex, options });
      return (
        render?.(tex) ??
        `<span class="katex"><math xmlns="http://www.w3.org/1998/Math/MathML"><msup><mi>x</mi><mn>2</mn></msup><annotation encoding="application/x-tex">${tex}</annotation></math></span>`
      );
    },
  };
  return { katex, calls };
}

function mockMathRect(width: number, height: number) {
  return spyOn(
    dom.window.Element.prototype as unknown as { getBoundingClientRect(): DOMRect },
    "getBoundingClientRect",
  ).mockReturnValue({
    width,
    height,
    top: 0,
    left: 0,
    bottom: height,
    right: width,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect);
}

describe("mermaid math resolver", () => {
  test("typesets MathML, removes the source annotation, and caches by size and expression", () => {
    const spy = mockMathRect(42, 18);
    try {
      const { katex, calls } = fakeKatex();
      const resolve = createMermaidMathResolver(katex);
      expect(mermaidNeedsMath('flowchart LR\n  A["$$x^2$$"] --> B')).toBe(true);
      expect(mermaidNeedsMath("flowchart LR\n  A --> B")).toBe(false);

      const first = resolve("x^2", 16);
      expect(first).not.toBeNull();
      const markup = first as { html: string; width: number; height: number };
      expect(markup.html).toContain("<math");
      expect(markup.html).toContain("<msup>");
      expect(markup.html).not.toContain("annotation");
      expect(markup.width).toBe(42);
      expect(markup.height).toBe(18);
      expect(calls[0]?.options).toMatchObject({
        displayMode: true,
        output: "mathml",
        throwOnError: true,
        trust: false,
        strict: "ignore",
        maxSize: 20,
        maxExpand: 1000,
      });

      expect(resolve("x^2", 16)).toBe(first);
      expect(calls.length).toBe(1);
      resolve("x^2", 20);
      expect(calls.length).toBe(2);
    } finally {
      spy.mockRestore();
    }
  });

  test("returns null for unsupported TeX and caches the failure", () => {
    const { katex, calls } = fakeKatex(() => {
      throw new Error("KaTeX parse error");
    });
    const resolve = createMermaidMathResolver(katex);
    expect(resolve("\\badcommand", 16)).toBeNull();
    expect(resolve("\\badcommand", 16)).toBeNull();
    expect(calls.length).toBe(1);
  });

  test("bounds the typeset cache to the newest expressions", () => {
    const { katex, calls } = fakeKatex(() => "<math><mi>x</mi></math>");
    const resolve = createMermaidMathResolver(katex);
    for (let index = 0; index < MERMAID_MATH_CACHE_LIMIT; index += 1) {
      resolve(`x_${index}`, 16);
    }
    expect(calls.length).toBe(MERMAID_MATH_CACHE_LIMIT);
    resolve("x_0", 16);
    expect(calls.length).toBe(MERMAID_MATH_CACHE_LIMIT);
    resolve(`x_${MERMAID_MATH_CACHE_LIMIT}`, 16);
    expect(calls.length).toBe(MERMAID_MATH_CACHE_LIMIT + 1);
    resolve(`x_${MERMAID_MATH_CACHE_LIMIT}`, 16);
    expect(calls.length).toBe(MERMAID_MATH_CACHE_LIMIT + 1);
    resolve("x_0", 16);
    expect(calls.length).toBe(MERMAID_MATH_CACHE_LIMIT + 2);
  });
});

describe("mermaid math sanitizer", () => {
  test("keeps KaTeX MathML inside foreignObject and strips active content", () => {
    const node = sanitizeMathMermaidSvg(
      [
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40">',
        '<foreignObject class="pele-math" x="4" y="4" width="40" height="18">',
        '<div xmlns="http://www.w3.org/1999/xhtml" style="display:flex">',
        '<span class="katex"><math xmlns="http://www.w3.org/1998/Math/MathML" display="block">',
        '<mrow><msup><mi>x</mi><mn>2</mn></msup>',
        '<mfrac linethickness="1"><mi>a</mi><mi>b</mi></mfrac></mrow>',
        '<mtext mathcolor="red" onclick="alert(1)">ok</mtext>',
        "</math></span>",
        '<img src="https://evil.test/x.png" onerror="alert(1)" />',
        '<a href="https://evil.test">link</a>',
        "<script>alert(1)</script>",
        "<style>text{fill:red}</style>",
        "</div></foreignObject>",
        '<a href="https://evil.test"><text>link</text></a>',
        '<image href="https://evil.test/pixel.png" />',
        '<rect href="https://evil.test" src="x" width="2" height="2" />',
        "</svg>",
      ].join(""),
    );
    const host = dom.window.document.createElement("div");
    host.append(node);
    const math = host.querySelector("math");
    expect(math).not.toBeNull();
    expect(host.querySelector("foreignObject")).not.toBeNull();
    expect(host.querySelector("msup")).not.toBeNull();
    expect(host.querySelector("mfrac")?.getAttribute("linethickness")).toBe("1");
    const text = host.querySelector("mtext");
    expect(text?.getAttribute("mathcolor")).toBe("red");
    expect(text?.getAttribute("onclick")).toBeNull();
    expect(host.querySelector("a")).toBeNull();
    expect(host.querySelector("img")).toBeNull();
    expect(host.querySelector("image")).toBeNull();
    expect(host.querySelector("script")).toBeNull();
    expect(host.querySelector("style")).toBeNull();
    const rect = host.querySelector("rect");
    expect(rect).not.toBeNull();
    expect(rect?.getAttribute("href")).toBeNull();
    expect(rect?.getAttribute("src")).toBeNull();
  });
});

describe("mermaid engine math loading", () => {
  test("does not load KaTeX for a diagram without math labels", async () => {
    const { module, mounts } = fakePele();
    let katexLoads = 0;
    const { katex } = fakeKatex();
    const engine = createMermaidEngine(
      async () => module,
      async () => {
        katexLoads += 1;
        return katex;
      },
    );
    const prepared = await engine.prepare("flowchart LR\n  A --> B");
    const container = dom.window.document.createElement("div");
    prepared.mount(container, "flowchart LR\n  A --> B");
    expect(katexLoads).toBe(0);
    expect(mounts[0]?.options.math).toBeUndefined();
    expect(mounts[0]?.options.sanitize).toBe(sanitizeMermaidSvg);
  });

  test("loads KaTeX once and mounts math labels with the math sanitizer", async () => {
    const { module, mounts } = fakePele();
    let katexLoads = 0;
    const { katex } = fakeKatex();
    const engine = createMermaidEngine(
      async () => module,
      async () => {
        katexLoads += 1;
        return katex;
      },
    );
    const source = 'flowchart LR\n  A["$$x^2$$"] --> B';
    const prepared = await engine.prepare(source);
    await engine.prepare('flowchart LR\n  C["$$y$$"] --> D');
    expect(katexLoads).toBe(1);
    const container = dom.window.document.createElement("div");
    prepared.mount(container, source);
    const call = mounts[0];
    expect(call?.options.sanitize).toBe(sanitizeMathMermaidSvg);
    expect(typeof call?.options.math).toBe("function");
    const resolve = call?.options.math as (tex: string, size: number) => unknown;
    expect(resolve("x^2", 16)).toMatchObject({ html: expect.stringContaining("<math") });
  });

  test("renders without math when KaTeX fails to load and retries on the next prepare", async () => {
    const { module, mounts } = fakePele();
    let katexLoads = 0;
    const { katex } = fakeKatex();
    const engine = createMermaidEngine(
      async () => module,
      async () => {
        katexLoads += 1;
        if (katexLoads === 1) throw new Error("katex chunk failed");
        return katex;
      },
    );
    const source = 'flowchart LR\n  A["$$x^2$$"] --> B';
    const container = dom.window.document.createElement("div");
    const first = await engine.prepare(source);
    first.mount(container, source);
    expect(mounts[0]?.options.math).toBeUndefined();
    expect(mounts[0]?.options.sanitize).toBe(sanitizeMermaidSvg);

    const second = await engine.prepare(source);
    second.mount(container, source);
    expect(mounts[1]?.options.sanitize).toBe(sanitizeMathMermaidSvg);
    expect(typeof mounts[1]?.options.math).toBe("function");
    expect(katexLoads).toBe(2);
  });
});
