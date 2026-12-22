import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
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
});
