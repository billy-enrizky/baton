/// Lazy KaTeX typesetting for prose math. renderMarkdown writes a safe
/// placeholder span with the TeX source as readable fallback; this module
/// loads KaTeX only when such a span exists, sanitizes the rendered HTML, and
/// caches results by display mode and expression.

import { sanitizeMathHtml } from "./sanitize";

export const MARKDOWN_MATH_KATEX_SETTINGS = {
  trust: false,
  maxSize: 20,
  maxExpand: 1000,
  strict: "ignore",
} as const;

export const MARKDOWN_MATH_CACHE_LIMIT = 512;
export const MARKDOWN_MATH_CACHE_MAX_CHARS = 1_000_000;
export const MARKDOWN_MATH_MAX_ELEMENTS = 64;
export const MARKDOWN_MATH_MAX_SOURCE_CHARS = 4000;

type Katex = typeof import("katex")["default"];
export type MarkdownMathRenderer = Pick<Katex, "renderToString">;

type CacheEntry = { html: string | null; size: number };

const cache = new Map<string, CacheEntry>();
let cacheChars = 0;
let katexPromise: Promise<Katex> | null = null;

function loadKatex(): Promise<Katex> {
  katexPromise ??= import("katex").then(
    (module) => module.default,
    (error: unknown) => {
      katexPromise = null;
      throw error;
    },
  );
  return katexPromise;
}

function remember(key: string, html: string | null): void {
  if (cache.has(key)) return;
  const size = key.length + (html?.length ?? 0) + 64;
  if (size > MARKDOWN_MATH_CACHE_MAX_CHARS) return;
  cache.set(key, { html, size });
  cacheChars += size;
  while (cache.size > MARKDOWN_MATH_CACHE_LIMIT || cacheChars > MARKDOWN_MATH_CACHE_MAX_CHARS) {
    const oldest = cache.keys().next();
    if (oldest.done) break;
    const entry = cache.get(oldest.value);
    cache.delete(oldest.value);
    if (entry) cacheChars -= entry.size;
  }
}

function renderMath(renderer: MarkdownMathRenderer, tex: string, display: boolean): string | null {
  const key = `${display ? "d" : "i"}:${tex}`;
  const cached = cache.get(key);
  if (cached) return cached.html;
  let html: string | null = null;
  try {
    html = sanitizeMathHtml(
      renderer.renderToString(tex, {
        ...MARKDOWN_MATH_KATEX_SETTINGS,
        displayMode: display,
        throwOnError: true,
      }),
    );
  } catch {
    html = null;
  }
  remember(key, html);
  return html;
}

export async function typesetMathInElement(
  root: HTMLElement | null | undefined,
  loader: () => Promise<MarkdownMathRenderer> = loadKatex,
): Promise<number> {
  if (!root) return 0;
  const nodes = Array.from(root.querySelectorAll<HTMLElement>("[data-baton-math]")).filter(
    (node) => node.dataset.mathTypeset === undefined,
  );
  if (nodes.length === 0) return 0;

  let renderer: MarkdownMathRenderer;
  try {
    renderer = await loader();
  } catch {
    return 0;
  }

  let rendered = 0;
  for (const node of nodes.slice(0, MARKDOWN_MATH_MAX_ELEMENTS)) {
    if (!node.isConnected) continue;
    const source = (node.dataset.mathSource ?? node.textContent ?? "").trim();
    const display =
      node.dataset.mathDisplay === "true" || node.classList.contains("md-math--display");
    if (!source || source.length > MARKDOWN_MATH_MAX_SOURCE_CHARS) {
      node.dataset.mathTypeset = "invalid";
      node.classList.add("md-math--invalid");
      continue;
    }
    const html = renderMath(renderer, source, display);
    if (html === null) {
      node.dataset.mathTypeset = "invalid";
      node.classList.add("md-math--invalid");
      continue;
    }
    node.innerHTML = html;
    node.classList.add("md-math--typeset");
    node.dataset.mathTypeset = "true";
    rendered += 1;
  }
  return rendered;
}
