/// Mermaid diagrams inside fenced `mermaid` blocks. Pele turns the untrusted
/// model source into SVG; DOMPurify strips anything that could navigate, run
/// script, or fetch remote content before the SVG reaches the page. The
/// renderer and each diagram type load lazily, so a thread without diagrams
/// pays nothing at startup.

import DOMPurify, { type Config, type WindowLike } from "dompurify";
import type { DiagramType } from "pele/lazy";

export const MERMAID_MAX_SOURCE_CHARS = 50_000;
export const MERMAID_MAX_EDGES = 500;
export const MERMAID_LIMIT = 100_000;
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
): MermaidEngine {
  let modulePromise: Promise<PeleModule> | null = null;
  let loaded: PeleModule | null = null;
  const typeLoads = new Map<DiagramType, Promise<boolean>>();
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
    await load;
    return {
      type,
      mount(container, text, options = {}) {
        draws += 1;
        if (draws % 500 === 0) pele.forgetTextWidths();
        const mounted = pele.mount(container, text.trim(), {
          idPrefix: options.idPrefix,
          fontFamily: MERMAID_FONT_FAMILY,
          fontFamilyMono: MERMAID_FONT_MONO,
          links: false,
          images: false,
          zoom: false,
          autoDirection: false,
          maxEdges: MERMAID_MAX_EDGES,
          limit: MERMAID_LIMIT,
          sanitize: sanitizeMermaidSvg,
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
