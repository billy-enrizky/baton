import DOMPurify, { type Config } from "dompurify";

export const SANITIZE_OPTIONS: Config = {
  ADD_ATTR: ["target"],
  FORBID_ATTR: ["data-copy-code", "data-code-block"],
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

export function sanitizeHtml(html: string): string {
  if (typeof window === "undefined") {
    throw new Error("sanitizeHtml requires a browser window");
  }
  return DOMPurify.sanitize(html, SANITIZE_OPTIONS);
}
