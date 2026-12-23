import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const installer = join(import.meta.dirname, "..", "native", "install.sh");

describe.skipIf(process.platform === "win32")("native host installer", () => {
  test("writes an executable wrapper and a scoped manifest", () => {
    const root = mkdtempSync(join(tmpdir(), "baton-native-installer-"));
    try {
      const result = Bun.spawnSync([
        "sh",
        installer,
        "--extension-id",
        "abcdefghijklmnop",
        "--baton-bin",
        "/bin/echo",
        "--home",
        join(root, "home"),
        "--install-dir",
        join(root, "install"),
        "--browser-dir",
        join(root, "browser"),
      ]);
      expect(result.exitCode).toBe(0);
      const manifestPath = join(root, "browser", "com.baton.host.json");
      expect(existsSync(manifestPath)).toBe(true);
      const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
      expect(manifest.allowed_origins).toEqual(["chrome-extension://abcdefghijklmnop/"]);
      expect(manifest.path).toBe(join(root, "install", "baton-native-host"));
      expect(statSync(manifest.path).mode & 0o111).toBeTruthy();
      const wrapper = readFileSync(manifest.path, "utf8");
      expect(wrapper).toContain("native-host");
      expect(wrapper).toContain("PATH=");
      expect(wrapper).toContain("export BATON_HOME PATH");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
