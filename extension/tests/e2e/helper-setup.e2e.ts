import { Database } from "bun:sqlite";
import { chromium, type Page } from "playwright";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { extensionIdForDir } from "./extensionId";
import { HELPER_INSTALLERS_PUBLISHED } from "../../src/workspace/helperInstall";

// Cold-start helper install e2e: a clean Chrome profile with no native host
// manifest must show the friendly setup screen, then transition to the project
// chooser on its own the moment the helper manifest appears, with no reload.
// It then proves the extension keeps working after Chrome suspends the MV3
// service worker.

const extensionRoot = join(import.meta.dirname, "..", "..");
const archive = join(extensionRoot, "baton-extension.zip");
const profile = mkdtempSync(join(tmpdir(), "baton-helper-profile-"));
const unpacked = mkdtempSync(join(tmpdir(), "baton-helper-unpacked-"));
const batonHome = mkdtempSync(join(tmpdir(), "baton-helper-home-"));
const localHome = join(batonHome, "user-home");
const fakeBin = mkdtempSync(join(tmpdir(), "baton-helper-bin-"));
const errors: string[] = [];

const configuredBin = process.env.BATON_BIN;
const localBin = join(extensionRoot, "..", "target", "debug", "baton");
const batonSource = configuredBin
  ? configuredBin.includes("/") || configuredBin.includes("\\")
    ? configuredBin
    : Bun.which(configuredBin)
  : existsSync(localBin)
    ? localBin
    : Bun.which("baton");
if (!batonSource) throw new Error("baton binary not found for the helper e2e");
const batonBinDir = mkdtempSync(join(tmpdir(), "baton-helper-baton-"));
const batonBin = join(
  batonBinDir,
  process.platform === "win32" ? "baton.exe" : "baton",
);
copyFileSync(batonSource, batonBin);
chmodSync(batonBin, 0o755);

const keychainStore = join(fakeBin, "keychain-store");
mkdirSync(keychainStore, { recursive: true });
const fakeSecurity = join(fakeBin, "security");
writeFileSync(
  fakeSecurity,
  `#!/bin/sh
root='${keychainStore}'
command="$1"
shift
account=''
while [ $# -gt 0 ]; do
  case "$1" in
    -a) account="$2"; shift 2 ;;
    -w) shift ;;
    *) shift ;;
  esac
done
case "$command" in
  add-generic-password)
    IFS= read -r first
    IFS= read -r second
    [ "$first" = "$second" ] || exit 1
    printf '%s' "$first" > "$root/$account" ;;
  find-generic-password)
    [ -f "$root/$account" ] || exit 44
    cat "$root/$account" ;;
  delete-generic-password)
    [ -f "$root/$account" ] || exit 44
    rm -f "$root/$account" ;;
  *) exit 2 ;;
esac
`,
);
chmodSync(fakeSecurity, 0o755);

const unpack = process.platform === "win32"
  ? Bun.spawnSync(["tar", "-xf", archive, "-C", unpacked])
  : Bun.spawnSync(["unzip", "-q", archive, "-d", unpacked]);
if (unpack.exitCode !== 0) {
  throw new Error(`failed to unpack ${archive}: ${unpack.stderr.toString()}`);
}
const extensionId = extensionIdForDir(realpathSync(unpacked));

const localEnv = {
  BATON_HOME: batonHome,
  HOME: localHome,
  CLAUDE_CONFIG_DIR: join(localHome, ".claude"),
  CODEX_HOME: join(localHome, ".codex"),
  CURSOR_HOME: join(localHome, ".cursor"),
  GROK_HOME: join(localHome, ".grok"),
  GEMINI_HOME: join(localHome, ".gemini"),
  XDG_CONFIG_HOME: join(localHome, ".config"),
  BATON_KEYCHAIN_COMMAND: fakeSecurity,
  BATON_KEYCHAIN_KIND: "security",
  BATON_NATIVE_HOST_NO_AUTOSTART: "0",
  PATH: `${fakeBin}:/usr/bin:/bin`,
};
for (const dir of [
  localEnv.CLAUDE_CONFIG_DIR,
  localEnv.CODEX_HOME,
  localEnv.CURSOR_HOME,
  localEnv.GROK_HOME,
  localEnv.GEMINI_HOME,
  localEnv.XDG_CONFIG_HOME,
]) {
  mkdirSync(dir, { recursive: true });
}

const executablePath = process.env.BATON_CHROME_EXECUTABLE;
const headful = process.env.BATON_HEADFUL === "1";
const context = await chromium.launchPersistentContext(profile, {
  ...(executablePath ? { executablePath } : { channel: "chromium" }),
  headless: !headful,
  viewport: { width: 1280, height: 900 },
  args: [
    `--disable-extensions-except=${unpacked}`,
    `--load-extension=${unpacked}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--use-mock-keychain",
    "--password-store=basic",
  ],
  ignoreDefaultArgs: ["--disable-extensions"],
});

await context.addInitScript(() => {
  const screens: string[] = [];
  (
    globalThis as unknown as { __batonScreenHistory?: string[] }
  ).__batonScreenHistory = screens;
  const sample = () => {
    const screen = document.querySelector("[data-helper-setup]")
      ? "helper"
      : document.querySelector(".project-chooser")
        ? "chooser"
        : document.querySelector("[data-onboarding-landing]")
          ? "landing"
          : null;
    if (screen && screens[screens.length - 1] !== screen) screens.push(screen);
  };
  new MutationObserver(sample).observe(document, { childList: true, subtree: true });
});

async function screenHistory(page: Page): Promise<string[]> {
  return page.evaluate(
    () =>
      (
        globalThis as unknown as { __batonScreenHistory?: string[] }
      ).__batonScreenHistory ?? [],
  );
}

function watch(page: Page) {
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("pageerror", (error) => errors.push(error.message));
}

async function settleTransitions(page: Page) {
  await page.evaluate(() =>
    Promise.all(
      document
        .getAnimations()
        .filter((animation) => {
          const timing = animation.effect?.getComputedTiming();
          return timing !== undefined && timing.endTime !== Infinity;
        })
        .map((animation) => animation.finished.catch(() => undefined)),
    ),
  );
}

async function capture(page: Page, path: string) {
  const previous = page.viewportSize();
  await page.setViewportSize({ width: 1448, height: 1018 });
  await settleTransitions(page);
  await page.screenshot({ path });
  if (previous) await page.setViewportSize(previous);
}

function writeNativeHostManifest() {
  const nativeDir = join(profile, "NativeMessagingHosts");
  mkdirSync(nativeDir, { recursive: true });
  const wrapper = join(
    mkdtempSync(join(tmpdir(), "baton-helper-native-")),
    process.platform === "win32" ? "native-host.cmd" : "native-host.sh",
  );
  if (process.platform === "win32") {
    writeFileSync(
      wrapper,
      `@echo off\r\nset BATON_HOME=${batonHome}\r\n"${batonBin}" native-host\r\n`,
    );
  } else {
    const shellQuote = (value: string) => `'${value.replace(/'/g, "'\\''")}'`;
    const exports = Object.entries(localEnv)
      .map(([key, value]) => `${key}=${shellQuote(value)}\nexport ${key}`)
      .join("\n");
    writeFileSync(
      wrapper,
      `#!/bin/sh\n${exports}\nexec ${shellQuote(batonBin)} native-host\n`,
    );
    chmodSync(wrapper, 0o755);
  }
  writeFileSync(
    join(nativeDir, "com.baton.host.json"),
    JSON.stringify(
      {
        name: "com.baton.host",
        description: "Baton native messaging host",
        path: wrapper,
        type: "stdio",
        allowed_origins: [`chrome-extension://${extensionId}/`],
      },
      null,
      2,
    ),
  );
  return wrapper;
}

function stopAutoStartedServer() {
  try {
    if (!existsSync(join(batonHome, "baton.sqlite"))) return;
    const db = new Database(join(batonHome, "baton.sqlite"), { readonly: true });
    const claims = db
      .query("select pid from host_claim limit 1")
      .all() as { pid?: number }[];
    db.close();
    const pid = claims[0]?.pid;
    if (!pid) return;
    const signal = (name: string) =>
      Bun.spawnSync(["kill", `-${name}`, String(pid)]).exitCode === 0;
    if (!signal("TERM")) return;
    for (let attempt = 0; attempt < 100; attempt++) {
      if (!signal("0")) return;
      Bun.sleepSync(25);
    }
    signal("KILL");
  } catch {
    // No store exists when startup failed early.
  }
}

let satisfied = false;
let browserCdp: import("playwright").CDPSession | undefined;
try {
  const worker =
    context.serviceWorkers()[0] ??
    (await context.waitForEvent("serviceworker", { timeout: 15000 }));
  const ready = await worker.evaluate(async () => {
    if (!chrome.action.onClicked.hasListeners()) return false;
    await chrome.action.getTitle({});
    return true;
  });
  if (!ready) throw new Error("extension action listener is not ready");

  const existingPages = context.pages();
  const page = existingPages[0] ?? (await context.newPage());
  await Promise.all(existingPages.slice(1).map((extra) => extra.close()));
  await page.bringToFront();
  watch(page);
  context.on("page", watch);

  const browser = context.browser();
  if (!browser) throw new Error("persistent context has no browser");
  const cdp = await browser.newBrowserCDPSession();
  browserCdp = cdp;
  const { targetInfos } = await cdp.send("Target.getTargets", { filter: [{}] });
  const tabTarget = targetInfos.find((target) => target.type === "tab");
  if (!tabTarget) throw new Error("no tab target for the action");
  await cdp.send("Target.activateTarget", { targetId: tabTarget.targetId });
  const actionStart = Date.now();
  const workspacePromise = context.waitForEvent("page", { timeout: 15000 });
  await cdp.send("Extensions.triggerAction", {
    id: extensionId,
    targetId: tabTarget.targetId,
  });
  const workspace = await workspacePromise;
  await workspace.waitForLoadState("domcontentloaded");

  // No helper manifest is installed: the first screen is the friendly download
  // screen, not a raw native-messaging error.
  const helper = workspace.locator("[data-helper-setup]");
  await helper.waitFor({ timeout: 20000 });
  const helperVisibleMs = Date.now() - actionStart;
  const firstScreens = await screenHistory(workspace);
  if (firstScreens.join(" -> ") !== "helper") {
    throw new Error(
      `helper first paint flickered through: ${firstScreens.join(" -> ") || "nothing"}`,
    );
  }
  if ((await workspace.locator("h1").textContent()) !== "Baton") {
    throw new Error("unexpected workspace heading");
  }
  if ((await helper.locator("h2").textContent()) !== "Set up Baton Helper") {
    throw new Error("helper setup heading is wrong");
  }
  const asset = await helper.getAttribute("data-helper-platform");
  if (!asset || !/\.(pkg|msi|deb)$/.test(asset)) {
    throw new Error(`helper platform did not resolve to an installer asset: ${asset}`);
  }
  const download = helper.locator('[data-action="download-helper"]');
  if (HELPER_INSTALLERS_PUBLISHED) {
    if ((await download.count()) !== 1) {
      throw new Error("helper setup must offer the published installer");
    }
    const href = await download.getAttribute("href");
    const direct = `https://github.com/billy-enrizky/baton/releases/latest/download/${asset}`;
    if (href !== direct) {
      throw new Error(`unexpected helper download link: ${href}`);
    }
    if ((await download.getAttribute("target")) !== "_blank") {
      throw new Error("helper download must open in a new tab so this page keeps polling");
    }
  } else if ((await download.count()) !== 0) {
    throw new Error("unpublished installers must not show a download action");
  }
  if ((await helper.locator(".helper-setup__primary").count()) !== 1) {
    throw new Error("helper setup must have exactly one filled primary action");
  }
  const lead = (await helper.locator(".helper-setup__lead").textContent()) ?? "";
  if (!lead.includes("Baton needs a helper app")) {
    throw new Error(`helper lead copy is wrong: ${lead}`);
  }
  const steps = await helper.locator("[data-helper-steps] li").allTextContents();
  const windows = process.platform === "win32";
  if (
    steps.length !== 3 ||
    !steps[0]?.includes("Copy the command below") ||
    !steps[1]?.includes(windows ? "Open PowerShell" : "Open Terminal") ||
    !steps[1]?.includes(windows ? "press Enter" : "press Return") ||
    !steps[2]?.includes("connects on its own")
  ) {
    throw new Error(`helper steps copy is wrong: ${steps.join(" | ")}`);
  }
  const copyCommand = helper.locator('[data-action="copy-helper-command"]');
  if ((await copyCommand.count()) !== 1) {
    throw new Error("helper setup must offer one copyable install command");
  }
  if ((await copyCommand.getAttribute("class")) !== "helper-setup__primary") {
    throw new Error("the copy command must be the filled primary action");
  }
  await copyCommand.click();
  await workspace.waitForFunction(
    () =>
      document.querySelector('[data-action="copy-helper-command"]')?.textContent ===
      "Copied",
    undefined,
    { timeout: 5000 },
  );
  if (await helper.locator("[data-helper-terminal]").getAttribute("open") !== null) {
    throw new Error("Terminal setup should start collapsed");
  }
  if (await helper.locator("[data-helper-details]").getAttribute("open") !== null) {
    throw new Error("Technical details should start collapsed");
  }
  const detail = (await helper.locator("[data-helper-detail]").textContent()) ?? "";
  if (!detail.trim()) throw new Error("technical detail is empty");
  const visibleText = await workspace.evaluate(() => document.body.innerText);
  for (const pattern of [
    /native messaging/i,
    /serve\.sock/i,
    /baton serve/i,
    /\bbroker\b/i,
    /native host/i,
    /specified native messaging host not found/i,
  ]) {
    if (pattern.test(visibleText)) {
      throw new Error(`helper screen leaks jargon ${pattern}: ${visibleText}`);
    }
  }
  if (process.env.BATON_E2E_HELPER_SCREENSHOT) {
    await capture(workspace, process.env.BATON_E2E_HELPER_SCREENSHOT);
  }
  if (process.env.BATON_E2E_HELPER_LIGHT_SCREENSHOT) {
    await Promise.all([
      workspace.waitForNavigation({ waitUntil: "domcontentloaded" }),
      workspace.evaluate(async () => {
        await chrome.storage.local.set({ theme: "light" });
        location.reload();
      }),
    ]);
    await helper.waitFor({ timeout: 20000 });
    await capture(workspace, process.env.BATON_E2E_HELPER_LIGHT_SCREENSHOT);
    await Promise.all([
      workspace.waitForNavigation({ waitUntil: "domcontentloaded" }),
      workspace.evaluate(async () => {
        await chrome.storage.local.remove("theme");
        location.reload();
      }),
    ]);
    await helper.waitFor({ timeout: 20000 });
  }

  // Marker survives only if the page never reloads during the auto transition.
  await workspace.evaluate(() => {
    (window as unknown as { __batonHelperNoReload?: string }).__batonHelperNoReload =
      "kept";
  });

  // Simulate the installer registering the native host while the tab is open.
  const manifestWrittenAt = Date.now();
  writeNativeHostManifest();
  await workspace.locator('input[name="projectPath"]').waitFor({ timeout: 30000 });
  const autoTransitionMs = Date.now() - manifestWrittenAt;
  const marker = await workspace.evaluate(
    () => (window as unknown as { __batonHelperNoReload?: string }).__batonHelperNoReload,
  );
  if (marker !== "kept") {
    throw new Error("helper transition reloaded the page instead of polling in place");
  }
  if ((await workspace.locator("[data-helper-setup]").count()) !== 0) {
    throw new Error("helper screen stayed visible after the helper connected");
  }
  if ((await workspace.locator('[data-choose-project="true"]').count()) !== 1) {
    throw new Error("auto transition did not land on the project chooser");
  }
  const transitionScreens = await screenHistory(workspace);
  if (transitionScreens.join(" -> ") !== "helper -> chooser") {
    throw new Error(
      `helper transition flickered through: ${transitionScreens.join(" -> ")}`,
    );
  }
  await workspace.locator('.workspace__status[data-state="connected"]').waitFor({
    timeout: 15000,
  });
  if (!existsSync(join(batonHome, "serve.sock"))) {
    throw new Error("native host did not auto-start baton serve");
  }
  if (!existsSync(join(batonHome, "native-host", "credentials.json"))) {
    throw new Error("native host did not bootstrap its grant after install");
  }

  // Flicker regression: the reported sequence was a `profiles` timeout
  // followed by a `project-pick-folder` timeout, which used to flip the host
  // strip and paint a second surface. Any number of command timeouts must
  // keep the chooser on screen, keep the host connected, settle the loading
  // state, and show plain recovery copy instead of raw transport wording.
  await workspace.evaluate(() => {
    const runtime = chrome.runtime as unknown as {
      sendMessage: (...args: unknown[]) => Promise<unknown>;
    };
    const original = runtime.sendMessage.bind(chrome.runtime);
    (
      window as unknown as { __batonOrigTransport?: typeof original }
    ).__batonOrigTransport = original;
    const timeouts = [
      "Error: native host timed out (profiles)",
      "Error: native host timed out (project-pick-folder)",
    ];
    runtime.sendMessage = (async (...args: unknown[]) => {
      const payload = args[0] as
        | { type?: string; request?: { command?: string } }
        | undefined;
      const command =
        payload?.type === "baton-request" ? payload.request?.command : undefined;
      // Boot requests still in flight after the chooser lands (project list,
      // profiles, models, local-import) must not drain the sequence: only the
      // folder picker timeout is under test.
      if (command === "project-pick-folder" && timeouts.length > 0) {
        return { ok: false, error: timeouts.shift() };
      }
      return original(...args);
    }) as typeof runtime.sendMessage;
  });
  for (let attempt = 0; attempt < 2; attempt++) {
    await workspace.locator('[data-action="pick-project-folder"]').click();
    await workspace
      .locator("[data-project-preview][data-state='error']")
      .waitFor({ timeout: 10000 });
    if ((await workspace.locator("[data-helper-setup]").count()) !== 0) {
      throw new Error(`timeout ${attempt + 1} pushed the page back to helper setup`);
    }
    if ((await workspace.locator('[data-choose-project="true"]').count()) !== 1) {
      throw new Error(`timeout ${attempt + 1} dropped the project chooser`);
    }
    if (
      (await workspace.locator(".workspace__status").getAttribute("data-state")) !==
      "connected"
    ) {
      throw new Error(`timeout ${attempt + 1} flipped the host strip to unavailable`);
    }
    const chooserErrorCopy = (
      await workspace.locator("[data-project-preview]").textContent()
    )?.trim();
    if (chooserErrorCopy !== "Baton Helper is not responding.") {
      throw new Error(`chooser error copy is wrong: ${chooserErrorCopy}`);
    }
    const busyChooser = await workspace
      .locator(".project-chooser [aria-busy='true']")
      .count();
    if (busyChooser !== 0) {
      throw new Error(`chooser loading state stayed busy after timeout ${attempt + 1}`);
    }
  }
  const chooserText = await workspace.evaluate(() => document.body.innerText);
  if (/native host timed out/i.test(chooserText)) {
    throw new Error(`raw transport wording leaked into the chooser: ${chooserText}`);
  }
  if (chooserText.includes("Loading projects...")) {
    throw new Error("recent project loading never settled after the timeouts");
  }
  const timeoutScreens = await screenHistory(workspace);
  if (timeoutScreens.join(" -> ") !== "helper -> chooser") {
    throw new Error(`timeouts flickered through: ${timeoutScreens.join(" -> ")}`);
  }
  await workspace.evaluate(() => {
    const runtime = chrome.runtime as unknown as { sendMessage: unknown };
    const saved = (window as unknown as { __batonOrigTransport?: unknown }).__batonOrigTransport;
    if (saved) runtime.sendMessage = saved;
  });

  // Service-worker suspension: stop the MV3 worker, then prove a page request
  // respawns it, the host stays connected, and a real host request succeeds.
  type SwVersion = { versionId: string; scriptURL: string; runningStatus: string };
  const pageCdp = await context.newCDPSession(workspace);
  let onUpdate: (event: { versions?: SwVersion[] }) => void = () => undefined;
  const runningVersion = new Promise<SwVersion>((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error("timed out waiting for the extension service worker")),
      10000,
    );
    onUpdate = (event) => {
      const match = (event.versions ?? []).find(
        (version) =>
          version.scriptURL.startsWith(`chrome-extension://${extensionId}/`) &&
          version.runningStatus === "running",
      );
      if (!match) return;
      clearTimeout(timer);
      pageCdp.off("ServiceWorker.workerVersionUpdated", onUpdate);
      resolve(match);
    };
    pageCdp.on("ServiceWorker.workerVersionUpdated", onUpdate);
  });
  await pageCdp.send("ServiceWorker.enable");
  const version = await runningVersion;
  const stoppedAt = Date.now();
  await pageCdp.send("ServiceWorker.stopWorker", { versionId: version.versionId });
  await Bun.sleep(500);
  const pingReply = await workspace.evaluate(async () => {
    const reply = await chrome.runtime.sendMessage({
      type: "baton-request",
      request: { v: 1, kind: "request", id: 8801, command: "ping" },
    });
    return {
      ok: reply?.ok === true && reply?.response?.ok === true,
      raw: JSON.stringify(reply),
    };
  });
  if (!pingReply.ok) {
    throw new Error(`ping after service worker suspension failed: ${pingReply.raw}`);
  }
  try {
    await workspace.locator('.workspace__status[data-state="connected"]').waitFor({
      timeout: 15000,
    });
  } catch (error) {
    const statusState = await workspace.evaluate(() => ({
      state: document.querySelector(".workspace__status")?.getAttribute("data-state"),
      statusText: document.querySelector(".workspace__status")?.textContent?.trim(),
      errorText: document.querySelector(".workspace__error")?.textContent?.trim(),
      bodyText: document.body.innerText.slice(0, 500),
    }));
    throw new Error(
      `status did not recover after service worker suspension: ${JSON.stringify(statusState)} (${String(error)})`,
    );
  }
  await Bun.sleep(300);
  if (
    (await workspace.locator(".workspace__status").getAttribute("data-state")) !==
    "connected"
  ) {
    throw new Error("status left connected after service worker recovery");
  }
  const projectListOk = await workspace.evaluate(async () => {
    const reply = await chrome.runtime.sendMessage({
      type: "baton-request",
      request: {
        v: 1,
        kind: "request",
        id: 8802,
        command: "project-list",
        args: { limit: 5 },
      },
    });
    return reply?.ok === true && reply?.response?.ok === true;
  });
  if (!projectListOk) {
    throw new Error("project-list failed after service worker suspension");
  }
  const swRecoveryMs = Date.now() - stoppedAt;
  await pageCdp.detach();

  if (errors.length > 0) throw new Error(`console errors: ${errors.join("; ")}`);
  const userAgent = await workspace.evaluate(() => navigator.userAgent);
  console.log(
    JSON.stringify({
      headless: !headful,
      userAgent,
      extensionId,
      helperAsset: asset,
      helperVisibleMs,
      autoTransitionMs,
      swRecoveryMs,
      consoleErrors: errors.length,
    }),
  );
  satisfied = true;
} catch (error) {
  console.error(error instanceof Error ? (error.stack ?? error.message) : String(error));
  if (errors.length > 0) console.error(`console errors: ${errors.join("; ")}`);
} finally {
  if (!satisfied) {
    // Leave the diagnostics visible on failure.
    console.error(`helper e2e failed; profile kept at ${profile}`);
  }
  stopAutoStartedServer();
  try {
    if (browserCdp) {
      await Promise.race([
        browserCdp.send("Browser.close").catch(() => undefined),
        new Promise<void>((resolve) => setTimeout(resolve, 3000)),
      ]);
    }
  } catch {
    // The browser may already be gone after a failure.
  }
  try {
    await Promise.race([
      context.close(),
      new Promise<void>((resolve) => setTimeout(resolve, 5000)),
    ]);
  } catch {
    // A stopped service worker can keep Playwright's close pending; the
    // Browser.close above already shut Chrome down.
  }
  if (satisfied) {
    rmSync(profile, { recursive: true, force: true });
    rmSync(unpacked, { recursive: true, force: true });
    rmSync(batonHome, { recursive: true, force: true });
    rmSync(fakeBin, { recursive: true, force: true });
    rmSync(batonBinDir, { recursive: true, force: true });
  }
  process.exit(satisfied ? 0 : 1);
}
