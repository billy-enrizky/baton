import DOMPurify, { type Config, type WindowLike } from "dompurify";

export const SANITIZE_OPTIONS: Config = {
  ADD_ATTR: ["target"],
  FORBID_ATTR: [
    "data-copy-code",
    "data-code-block",
    "data-baton-math",
    "data-math-source",
    "data-math-display",
    "data-math-typeset",
  ],
  FORBID_TAGS: [
    "style",
    "form",
    "input",
    "button",
    "textarea",
    "select",
    "option",
    "img",
    "svg",
    "math",
  ],
};

// KaTeX renders prose math after the prose sanitizer. It emits HTML spans plus
// a hidden MathML twin for accessibility; both stay behind DOMPurify with
// scripts, links, images, and remote fetches forbidden.
export const MATH_SANITIZE_OPTIONS: Config = {
  USE_PROFILES: { html: true, mathMl: true },
  ADD_TAGS: ["semantics", "annotation", "svg", "path", "line"],
  ADD_ATTR: [
    "xmlns",
    "width",
    "height",
    "viewBox",
    "preserveAspectRatio",
    "d",
    "x1",
    "y1",
    "x2",
    "y2",
    "stroke-width",
  ],
  FORBID_TAGS: [
    "style",
    "script",
    "img",
    "image",
    "a",
    "iframe",
    "object",
    "embed",
    "form",
    "input",
    "button",
    "textarea",
    "select",
    "option",
    "link",
    "meta",
    "base",
  ],
  FORBID_ATTR: ["href", "xlink:href", "src", "srcset"],
};

type Purifier = ReturnType<typeof DOMPurify>;
let purifier: Purifier | null = null;
let purifierWindow: unknown = null;

function windowPurifier(): Purifier {
  const view = typeof window === "undefined" ? null : window;
  if (!view) throw new Error("sanitizeHtml requires a browser window");
  if (!purifier || purifierWindow !== view) {
    purifier = DOMPurify(view as unknown as WindowLike);
    purifierWindow = view;
  }
  return purifier;
}

export function sanitizeHtml(html: string): string {
  return windowPurifier().sanitize(html, SANITIZE_OPTIONS) as string;
}

export function sanitizeMathHtml(html: string): string {
  return windowPurifier().sanitize(html, MATH_SANITIZE_OPTIONS) as string;
}
