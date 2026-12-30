import { describe, expect, test } from "bun:test";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const installer = join(import.meta.dirname, "..", "native", "install.sh");

// Replace the desktop openers on PATH and record any call, so a test can
// prove the installer never launches a browser at the Chrome Web Store.
function stubOpeners(root: string) {
  const bin = join(root, "openers");
  mkdirSync(bin, { recursive: true });
  const calls = join(root, "opener-calls.txt");
  for (const name of ["open", "xdg-open"]) {
    const stub = join(bin, name);
    writeFileSync(stub, `#!/bin/sh\nprintf '%s\\n' "$*" >> '${calls}'\nexit 0\n`);
    chmodSync(stub, 0o755);
  }
  return { bin, calls };
}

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

  test("exports harness home variables before exec so they take effect", () => {
    const root = mkdtempSync(join(tmpdir(), "baton-native-installer-env-"));
    try {
      const codexHome = join(root, "codex");
      const claudeDir = join(root, "claude");
      const result = Bun.spawnSync(
        [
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
        ],
        {
          env: {
            ...process.env,
            CODEX_HOME: codexHome,
            CLAUDE_CONFIG_DIR: claudeDir,
          },
        },
      );
      expect(result.exitCode).toBe(0);
      const wrapper = readFileSync(join(root, "install", "baton-native-host"), "utf8");
      const execIndex = wrapper.indexOf("exec ");
      expect(execIndex).toBeGreaterThan(0);
      expect(wrapper.indexOf("export CODEX_HOME")).toBeGreaterThan(0);
      expect(wrapper.indexOf("export CODEX_HOME")).toBeLessThan(execIndex);
      expect(wrapper.indexOf("export CLAUDE_CONFIG_DIR")).toBeGreaterThan(0);
      expect(wrapper.indexOf("export CLAUDE_CONFIG_DIR")).toBeLessThan(execIndex);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
  test("registers every installed Chromium browser and skips absent ones", () => {
    const root = mkdtempSync(join(tmpdir(), "baton-native-browsers-"));
    try {
      const support =
        process.platform === "darwin"
          ? join(root, "Library", "Application Support")
          : join(root, ".config");
      const installed: Record<string, string> = {
        chrome:
          process.platform === "darwin"
            ? join(support, "Google", "Chrome")
            : join(support, "google-chrome"),
        brave:
          process.platform === "darwin"
            ? join(support, "BraveSoftware", "Brave-Browser")
            : join(support, "BraveSoftware", "Brave-Browser"),
        edge:
          process.platform === "darwin"
            ? join(support, "Microsoft Edge")
            : join(support, "microsoft-edge"),
      };
      for (const dir of Object.values(installed)) {
        mkdirSync(dir, { recursive: true });
      }
      const result = Bun.spawnSync(
        [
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
        ],
        {
          env: {
            ...process.env,
            HOME: root,
            XDG_CONFIG_HOME: join(root, ".config"),
          },
        },
      );
      expect(result.exitCode).toBe(0);
      for (const dir of Object.values(installed)) {
        expect(existsSync(join(dir, "NativeMessagingHosts", "com.baton.host.json"))).toBe(true);
      }
      const absent =
        process.platform === "darwin"
          ? join(support, "Vivaldi", "NativeMessagingHosts")
          : join(support, "vivaldi", "NativeMessagingHosts");
      expect(existsSync(absent)).toBe(false);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("defaults the extension id from BATON_EXTENSION_ID and creates private state", () => {
    const root = mkdtempSync(join(tmpdir(), "baton-native-defaults-"));
    try {
      const browserDir = join(root, "browser");
      const home = join(root, "home");
      const openers = stubOpeners(root);
      const result = Bun.spawnSync(
        [
          "sh",
          installer,
          "--baton-bin",
          "/bin/echo",
          "--home",
          home,
          "--install-dir",
          join(root, "install"),
          "--browser-dir",
          browserDir,
          "--open-store",
        ],
        {
          env: {
            ...process.env,
            PATH: `${openers.bin}:${process.env.PATH ?? ""}`,
            BATON_EXTENSION_ID: "storeidstoreidstoreid",
            BATON_NO_STORE_OPEN: "1",
          },
        },
      );
      expect(result.exitCode).toBe(0);
      const manifest = JSON.parse(readFileSync(join(browserDir, "com.baton.host.json"), "utf8"));
      expect(manifest.allowed_origins).toEqual(["chrome-extension://storeidstoreidstoreid/"]);
      expect(statSync(join(home, "secrets.env")).mode & 0o777).toBe(0o600);
      expect(result.stdout.toString()).toContain(
        "https://chromewebstore.google.com/detail/storeidstoreidstoreid",
      );
      expect(existsSync(openers.calls)).toBe(false);
      const wrapper = readFileSync(join(root, "install", "baton-native-host"), "utf8");
      expect(wrapper).toContain('native-host "$@"');

      const missing = Bun.spawnSync(
        [
          "sh",
          installer,
          "--baton-bin",
          "/bin/echo",
          "--home",
          home,
          "--install-dir",
          join(root, "install"),
          "--browser-dir",
          browserDir,
        ],
        { env: { ...process.env, BATON_EXTENSION_ID: "" } },
      );
      expect(missing.exitCode).toBe(2);
      expect(missing.stderr.toString()).toContain("extension id is required");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

});


describe.skipIf(process.platform === "win32")("one-command helper install", () => {
  test("install-helper.sh downloads the native installer and registers the host", () => {
    const root = mkdtempSync(join(tmpdir(), "baton-helper-script-"));
    try {
      const repoRoot = join(import.meta.dirname, "..", "..");
      const home = join(root, "home");
      const browserRoot =
        process.platform === "darwin"
          ? join(home, "Library", "Application Support", "Google", "Chrome")
          : join(home, ".config", "google-chrome");
      mkdirSync(browserRoot, { recursive: true });
      const result = Bun.spawnSync(
        [
          "sh",
          join(repoRoot, "install-helper.sh"),
          "--extension-id",
          "abcdefghijklmnopabcdefghijklmnop",
          "--baton-bin",
          "/bin/echo",
        ],
        {
          env: {
            ...process.env,
            HOME: home,
            XDG_CONFIG_HOME: join(home, ".config"),
            BATON_HOME: join(root, "baton-home"),
            BATON_INSTALL_DIR: join(root, "bin"),
            BATON_RAW_BASE: `file://${repoRoot}`,
            BATON_EXTENSION_ID: "",
            BATON_BIN: "",
          },
        },
      );
      expect(result.exitCode).toBe(0);
      const manifest = JSON.parse(
        readFileSync(join(browserRoot, "NativeMessagingHosts", "com.baton.host.json"), "utf8"),
      );
      expect(manifest.allowed_origins).toEqual([
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop/",
      ]);
      expect(manifest.path).toBe(
        join(root, "baton-home", "native-host", "baton-native-host"),
      );
      expect(statSync(join(root, "baton-home", "secrets.env")).mode & 0o777).toBe(0o600);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("one-command helper scripts", () => {
  test("install-helper.sh installs the CLI, reads the store id, and registers the host", () => {
    const helper = join(import.meta.dirname, "..", "..", "install-helper.sh");
    expect(existsSync(helper)).toBe(true);
    const text = readFileSync(helper, "utf8");
    expect(text).toContain("install.sh");
    expect(text).toContain("extension/native/install.sh");
    expect(text).toContain("extension/cws.json");
    expect(text).toContain("--extension-id");
    expect(text).toContain("BATON_INSTALL_DIR");
    expect(text).toContain("--open-store");
  });

  test("native install script registers Chrome, Chrome for Testing, Chromium, Brave, Edge, Vivaldi, and Arc", () => {
    const sh = readFileSync(installer, "utf8");
    for (const marker of [
      "Google/Chrome/NativeMessagingHosts",
      "Google/ChromeForTesting/NativeMessagingHosts",
      "Chromium/NativeMessagingHosts",
      "BraveSoftware/Brave-Browser/NativeMessagingHosts",
      "Microsoft Edge/NativeMessagingHosts",
      "Vivaldi/NativeMessagingHosts",
      "Arc/NativeMessagingHosts",
      "google-chrome/NativeMessagingHosts",
      "microsoft-edge/NativeMessagingHosts",
      "vivaldi/NativeMessagingHosts",
    ]) {
      expect(sh).toContain(marker);
    }
    const ps1 = readFileSync(join(import.meta.dirname, "..", "native", "install.ps1"), "utf8");
    for (const marker of [
      "Software\\Google\\Chrome\\NativeMessagingHosts",
      "ChromeForTesting",
      "Software\\Chromium\\NativeMessagingHosts",
      "BraveSoftware\\Brave-Browser\\NativeMessagingHosts",
      "Microsoft\\Edge\\NativeMessagingHosts",
      "Software\\Vivaldi\\NativeMessagingHosts",
      "Software\\Arc\\NativeMessagingHosts",
      "native-host %*",
      "CLAUDE_CONFIG_DIR",
      "CODEX_HOME",
      "chromewebstore.google.com/detail/",
    ]) {
      expect(ps1).toContain(marker);
    }
    const helperPs1 = readFileSync(join(import.meta.dirname, "..", "..", "install-helper.ps1"), "utf8");
    expect(helperPs1).toContain("install.ps1");
    expect(helperPs1).toContain("extension/native/install.ps1");
    expect(helperPs1).toContain("extension/cws.json");
  });
});
