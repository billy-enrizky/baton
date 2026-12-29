import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const dist = join(import.meta.dirname, "..", "dist");

describe("built extension", () => {
  test("has a self-contained manifest and workspace", () => {
    const manifest = JSON.parse(readFileSync(join(dist, "manifest.json"), "utf8"));
    expect(manifest.background.service_worker).toBe("service-worker.js");
    expect(existsSync(join(dist, "service-worker.js"))).toBe(true);
    expect(existsSync(join(dist, "workspace.html"))).toBe(true);
    const html = readFileSync(join(dist, "workspace.html"), "utf8");
    expect(html).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(html).not.toMatch(/https?:\/\//i);
  });

  test("never reports a native host ping timeout from the worker", () => {
    const worker = readFileSync(join(dist, "service-worker.js"), "utf8");
    expect(worker).not.toContain("ping timed out");
    expect(worker).toContain("connectNative");
  });

  test("keeps status marks static and the sidebar skeleton gradient-free", () => {
    const assets = readdirSync(join(dist, "assets"));
    const stylesheet = assets.find(
      (name) => name.startsWith("workspace-") && name.endsWith(".css"),
    );
    if (!stylesheet) throw new Error("workspace stylesheet is missing");
    const css = readFileSync(join(dist, "assets", stylesheet), "utf8");
    for (const removed of [
      "baton-dot",
      "baton-skeleton",
      "baton-worker-glyph-wave",
      "baton-worker-pane-live",
      "right-panel__tab-label",
    ]) {
      expect(css).not.toContain(removed);
    }
    expect(css).not.toMatch(/\.sidebar__skeleton[^}]*gradient/s);
  });

  test("ships the shared spinner ring with a static reduced-motion fallback", () => {
    const assets = readdirSync(join(dist, "assets"));
    const stylesheet = assets.find(
      (name) => name.startsWith("workspace-") && name.endsWith(".css"),
    );
    if (!stylesheet) throw new Error("workspace stylesheet is missing");
    const css = readFileSync(join(dist, "assets", stylesheet), "utf8");
    expect(css).toMatch(/\.spinner__ring\{[^}]*animation:[^;}]*baton-spin/);
    expect(css).toMatch(/prefers-reduced-motion:reduce\)[^@]*\.spinner__ring\{[^}]*animation:none/);
  });
});
