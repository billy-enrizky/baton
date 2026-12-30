import type { BrowserContext, Page } from "playwright";

/// Records any visible `aria-busy="true"` element that has no spinner beneath
/// it. The audit runs after every DOM mutation and persists across reloads in
/// sessionStorage, so a loading state cannot slip by between assertions.
export function busySpinnerAuditInit() {
  const storageKey = "__baton_busy_without_spinner";
  let violations: string[] = [];
  try {
    const saved = JSON.parse(sessionStorage.getItem(storageKey) ?? "[]");
    if (Array.isArray(saved)) {
      violations = saved.filter((entry) => typeof entry === "string");
    }
  } catch {
    violations = [];
  }
  const persist = () => {
    try {
      sessionStorage.setItem(storageKey, JSON.stringify(violations));
    } catch {
      // Storage is unavailable on non-extension origins.
    }
  };
  const describe = (element: Element) => {
    const html = element as HTMLElement;
    const id = html.id ? `#${html.id}` : "";
    const classes = String(html.className ?? "")
      .trim()
      .split(/\s+/)
      .filter(Boolean)
      .map((entry) => `.${entry}`)
      .join("");
    return `${html.tagName.toLowerCase()}${id}${classes}`;
  };
  const isVisible = (element: Element) => {
    const style = getComputedStyle(element);
    return (
      style.display !== "none" &&
      style.visibility !== "hidden" &&
      element.getClientRects().length > 0
    );
  };
  const sample = () => {
    for (const busy of document.querySelectorAll('[aria-busy="true"]')) {
      if (!isVisible(busy)) continue;
      if (busy.matches("[data-spinner]") || busy.querySelector("[data-spinner]")) {
        continue;
      }
      const label = describe(busy);
      if (!violations.includes(label)) {
        violations.push(label);
        persist();
      }
    }
  };
  let scheduled = false;
  const schedule = () => {
    if (scheduled) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      sample();
    });
  };
  new MutationObserver(schedule).observe(document, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["aria-busy", "class", "style", "hidden"],
  });
  document.addEventListener("DOMContentLoaded", sample);
  sample();
}

export async function installBusyAudit(context: BrowserContext) {
  await context.addInitScript(busySpinnerAuditInit);
}

export async function assertBusyStatesHaveSpinners(page: Page) {
  const violations = await page.evaluate(() => {
    try {
      const saved = JSON.parse(
        sessionStorage.getItem("__baton_busy_without_spinner") ?? "[]",
      );
      return Array.isArray(saved) ? saved.filter((entry) => typeof entry === "string") : [];
    } catch {
      return [];
    }
  });
  if (violations.length > 0) {
    throw new Error(
      `visible loading states without a spinner: ${violations.join(", ")}`,
    );
  }
}
