/// Mermaid diagrams inside fenced `mermaid` blocks. Pele turns the untrusted
/// model source into SVG; DOMPurify strips anything that could navigate, run
/// script, or fetch remote content before the SVG reaches the page. The
/// renderer, each diagram type, and KaTeX for math labels load lazily, so a
/// thread without diagrams or math pays nothing at startup.

import DOMPurify, { type Config, type WindowLike } from "dompurify";
import type { DiagramType, MathMarkup, MathResolver } from "pele/lazy";

export const MERMAID_MAX_SOURCE_CHARS = 50_000;
export const MERMAID_MAX_EDGES = 500;
export const MERMAID_LIMIT = 100_000;
export const MERMAID_MATH_CACHE_LIMIT = 512;
export const MERMAID_FONT_FAMILY =
  '-apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif';
export const MERMAID_FONT_MONO =
  'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace';

export const MERMAID_SANITIZE_OPTIONS: Config & { RETURN_DOM_FRAGMENT: true } = {
  USE_PROFILES: { svg: true, svgFilters: true },
  FORBID_TAGS: ["a", "image", "foreignObject", "style"],
  FORBID_ATTR: ["href", "xlink:href", "src", "srcset"],
  RETURN_DOM_FRAGMENT: true,
};

// MathML element types KaTeX emits, without annotation (the resolver removes
// it), semantics (only a wrapper, so its content is kept), and mglyph (an image).
const KATEX_MATHML_TAGS = new Set([
  "math",
  "menclose",
  "mfrac",
  "mi",
  "mlabeledtr",
  "mn",
  "mo",
  "mover",
  "mpadded",
  "mphantom",
  "mroot",
  "mrow",
  "mspace",
  "msqrt",
  "mstyle",
  "msub",
  "msubsup",
  "msup",
  "mtable",
  "mtd",
  "mtext",
  "mtr",
  "munder",
  "munderover",
]);

// Presentation attributes KaTeX sets on those elements. The profiles already
// cover class, style, width, height, display, and xmlns.
const KATEX_MATHML_ATTRIBUTES = new Set([
  "accent",
  "accentunder",
  "columnalign",
  "columnlines",
  "columnspacing",
  "depth",
  "displaystyle",
  "fence",
  "largeop",
  "linebreak",
  "linethickness",
  "lspace",
  "mathbackground",
  "mathcolor",
  "mathsize",
  "mathvariant",
  "maxsize",
  "minsize",
  "notation",
  "rowlines",
  "rowspacing",
  "rspace",
  "scriptlevel",
  "separator",
  "stretchy",
  "voffset",
]);

// Pele puts MathML labels in a <foreignObject> with an HTML <div> around them.
export const MERMAID_MATH_SANITIZE_OPTIONS: Config & { RETURN_DOM_FRAGMENT: true } = {
  // DOMPurify still only accepts <math> under an HTML parent and checks every
  // MathML child's namespace.
  ADD_TAGS: ["foreignObject", ...KATEX_MATHML_TAGS],
  ADD_ATTR: (attribute, tagName) =>
    KATEX_MATHML_TAGS.has(tagName) && KATEX_MATHML_ATTRIBUTES.has(attribute),
  HTML_INTEGRATION_POINTS: { foreignobject: true },
  FORBID_ATTR: ["href", "xlink:href", "src", "srcset"],
  FORBID_TAGS: ["a", "img", "image", "script", "style"],
  USE_PROFILES: { svg: true, svgFilters: true, html: true },
  RETURN_DOM_FRAGMENT: true,
};

type Purifier = ReturnType<typeof DOMPurify>;
let purifier: Purifier | null = null;
let purifierWindow: unknown = null;

function svgPurifier(): Purifier {
  const view = typeof window === "undefined" ? null : window;
  if (!view) throw new Error("sanitizeMermaidSvg requires a browser window");
  if (!purifier || purifierWindow !== view) {
    purifier = DOMPurify(view as unknown as WindowLike);
    purifierWindow = view;
  }
  return purifier;
}

export function sanitizeMermaidSvg(svg: string): Node {
  const fragment = svgPurifier().sanitize(svg, MERMAID_SANITIZE_OPTIONS);
  if (!fragment) throw new Error("The diagram could not be sanitized.");
  return fragment;
}

export function sanitizeMathMermaidSvg(svg: string): Node {
  const fragment = svgPurifier().sanitize(svg, MERMAID_MATH_SANITIZE_OPTIONS);
  if (!fragment) throw new Error("The diagram could not be sanitized.");
  return fragment;
}

export function mermaidSourceProblem(source: string): string | null {
  const trimmed = source.trim();
  if (!trimmed) return "The diagram is empty.";
  if (trimmed.length > MERMAID_MAX_SOURCE_CHARS) return "This diagram is too long to render.";
  return null;
}

export function mermaidErrorMessage(error: unknown): string {
  const message =
    error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return message.trim() || "The diagram could not be rendered.";
}

export function mermaidNeedsMath(source: string): boolean {
  return source.includes("$$");
}

type KatexDefault = typeof import("katex")["default"];
export type MermaidKatex = Pick<KatexDefault, "renderToString">;

async function importKatex(): Promise<MermaidKatex> {
  const { default: katex } = await import("katex");
  return katex;
}

// Pele has no typesetter, so $$...$$ labels go through KaTeX. MathML output
// needs no KaTeX stylesheet or font files and stays inside the MV3 policy.
export function createMermaidMathResolver(katex: MermaidKatex): MathResolver {
  const typeset = new Map<string, MathMarkup | null>();
  let probe: HTMLDivElement | null = null;

  return (tex, size) => {
    const key = `${size}:${tex}`;
    if (typeset.has(key)) return typeset.get(key);
    let markup: MathMarkup | null = null;
    try {
      if (!probe || !probe.isConnected) {
        probe = document.createElement("div");
        probe.setAttribute("aria-hidden", "true");
        probe.style.cssText =
          "position:absolute;left:-9999px;visibility:hidden;display:inline-block;white-space:nowrap;pointer-events:none";
        document.body.append(probe);
      }
      probe.style.fontSize = `${size}px`;
      probe.innerHTML = katex.renderToString(tex, {
        displayMode: true,
        output: "mathml",
        throwOnError: true,
        // No \href, \url, \htmlClass, or other commands that emit active HTML.
        trust: false,
        strict: "ignore",
        maxSize: 20,
        maxExpand: 1000,
      });
      const expression = probe.querySelector("math");
      // The annotation repeats the TeX source; the sanitizer would keep its text.
      expression?.querySelector("annotation")?.remove();
      if (expression) {
        const { width, height } = expression.getBoundingClientRect();
        markup = { html: expression.outerHTML, width, height };
      }
    } catch {
      // Unsupported TeX stays readable as its source.
    }
    if (typeset.size >= MERMAID_MATH_CACHE_LIMIT) {
      const oldest = typeset.keys().next();
      if (!oldest.done) typeset.delete(oldest.value);
    }
    typeset.set(key, markup);
    return markup;
  };
}

type PeleModule = typeof import("pele/lazy");

export type MermaidRenderSize = { width: number; height: number; type: DiagramType };

export type MermaidMountOptions = {
  idPrefix?: string;
  onRender?: (size: MermaidRenderSize) => void;
  onError?: (message: string) => void;
};

export type PreparedMermaid = {
  type: DiagramType;
  mount: (
    container: HTMLElement,
    source: string,
    options?: MermaidMountOptions,
  ) => () => void;
};

export type MermaidEngine = {
  prepare(source: string): Promise<PreparedMermaid>;
  typeOf(source: string): DiagramType | null;
};

export function createMermaidEngine(
  loadModule: () => Promise<PeleModule> = () => import("pele/lazy"),
  loadKatex: () => Promise<MermaidKatex> = importKatex,
): MermaidEngine {
  let modulePromise: Promise<PeleModule> | null = null;
  let loaded: PeleModule | null = null;
  const typeLoads = new Map<DiagramType, Promise<boolean>>();
  let mathPromise: Promise<MathResolver | null> | null = null;
  let draws = 0;

  async function core(): Promise<PeleModule> {
    if (loaded) return loaded;
    modulePromise ??= loadModule().then(
      (module) => {
        loaded = module;
        return module;
      },
      (error: unknown) => {
        modulePromise = null;
        throw error;
      },
    );
    return modulePromise;
  }

  function math(): Promise<MathResolver | null> {
    mathPromise ??= loadKatex().then(
      (katex) => createMermaidMathResolver(katex),
      () => {
        mathPromise = null;
        return null;
      },
    );
    return mathPromise;
  }

  function detect(pele: PeleModule, source: string): DiagramType | null {
    try {
      return pele.detectType(source);
    } catch {
      return null;
    }
  }

  function typeOf(source: string): DiagramType | null {
    return loaded ? detect(loaded, source.trim()) : null;
  }

  async function prepare(source: string): Promise<PreparedMermaid> {
    const trimmed = source.trim();
    const problem = mermaidSourceProblem(trimmed);
    if (problem) throw new Error(problem);
    const pele = await core();
    const type = detect(pele, trimmed);
    if (!type) throw new Error("Baton cannot draw this diagram type.");
    let load = typeLoads.get(type);
    if (!load) {
      load = pele.load(type).catch((error: unknown) => {
        typeLoads.delete(type);
        throw error;
      });
      typeLoads.set(type, load);
    }
    const resolver = mermaidNeedsMath(trimmed) ? math() : Promise.resolve(null);
    const [, mathResolver] = await Promise.all([load, resolver]);
    return {
      type,
      mount(container, text, options = {}) {
        draws += 1;
        if (draws % 500 === 0) pele.forgetTextWidths();
        const payload = text.trim();
        const useMath = mathResolver && mermaidNeedsMath(payload) ? mathResolver : null;
        const mounted = pele.mount(container, payload, {
          idPrefix: options.idPrefix,
          fontFamily: MERMAID_FONT_FAMILY,
          fontFamilyMono: MERMAID_FONT_MONO,
          links: false,
          images: false,
          zoom: false,
          autoDirection: false,
          maxEdges: MERMAID_MAX_EDGES,
          limit: MERMAID_LIMIT,
          ...(useMath
            ? { math: useMath, sanitize: sanitizeMathMermaidSvg }
            : { sanitize: sanitizeMermaidSvg }),
          onRender: (result) =>
            options.onRender?.({ width: result.width, height: result.height, type: result.type }),
          onError: (error) => options.onError?.(mermaidErrorMessage(error)),
        });
        return () => mounted.destroy();
      },
    };
  }

  return { prepare, typeOf };
}

export const mermaidEngine = createMermaidEngine();
