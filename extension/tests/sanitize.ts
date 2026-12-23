import createDOMPurify from "dompurify";
import { JSDOM } from "jsdom";
import { SANITIZE_OPTIONS } from "../src/workspace/sanitize";

const { window } = new JSDOM("");
type Factory = (window: unknown) => { sanitize(html: string, config: typeof SANITIZE_OPTIONS): string };
const purify = (createDOMPurify as unknown as Factory)(window);

export function sanitize(html: string) {
  return purify.sanitize(html, SANITIZE_OPTIONS);
}
