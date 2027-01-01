import { Database } from "bun:sqlite";
import { chromium, type BrowserContext, type Page } from "playwright";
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
import { assertBusyStatesHaveSpinners, installBusyAudit } from "./busyAudit";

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
await installBusyAudit(context);

function screenHistoryInit() {
  const screens: string[] = [];
  (
    globalThis as unknown as { __batonScreenHistory?: string[] }
  ).__batonScreenHistory = screens;
  const sample = () => {
    const phase = document
      .querySelector("[data-surface]")
      ?.getAttribute("data-surface");
    const screen =
      phase === "boot" || document.querySelector("[data-boot-surface]")
        ? "boot"
        : phase === "helper" || document.querySelector("[data-helper-setup]")
          ? "helper"
          : phase === "chooser" ||
              document.querySelector(".project-chooser") ||
              document.querySelector('[data-choose-project="true"]')
            ? "chooser"
            : phase === "onboarding" ||
                document.querySelector("[data-onboarding-landing]")
              ? "landing"
              : phase === "workspace"
                ? "workspace"
                : null;
    if (screen && screens[screens.length - 1] !== screen) screens.push(screen);
  };
  new MutationObserver(sample).observe(document, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["data-surface"],
  });
}

await context.addInitScript(screenHistoryInit);

async function screenHistory(page: Page): Promise<string[]> {
  return page.evaluate(
    () =>
      (
        globalThis as unknown as { __batonScreenHistory?: string[] }
      ).__batonScreenHistory ?? [],
  );
}

/// True when `screens` ends with `tail` and everything before it is the
/// initial boot surface. The boot frame is optional because a fast probe can
/// settle before the MutationObserver sees it.
function matchesSurfaceTail(screens: string[], tail: string[]): boolean {
  if (screens.length < tail.length) return false;
  const prefix = screens.slice(0, screens.length - tail.length);
  return (
    prefix.every((screen) => screen === "boot") &&
    tail.every((screen, index) => screens[prefix.length + index] === screen)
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

function writeNativeHostManifest(targetProfile: string = profile) {
  const nativeDir = join(targetProfile, "NativeMessagingHosts");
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

type ChooserMock = {
  timeouts: Record<string, number>;
  hold: Record<string, number>;
  lateTimeouts: Record<string, { count: number; delayMs: number }>;
};

async function setChooserMock(
  page: Page,
  update: {
    timeouts?: Record<string, number>;
    hold?: Record<string, number>;
    lateTimeouts?: Record<string, { count: number; delayMs: number }>;
  },
) {
  await page.evaluate((patch) => {
    const mock = (window as unknown as { __batonChooserMock?: ChooserMock })
      .__batonChooserMock;
    if (!mock) throw new Error("chooser mock is not installed");
    if (patch.timeouts) Object.assign(mock.timeouts, patch.timeouts);
    if (patch.hold) Object.assign(mock.hold, patch.hold);
    if (patch.lateTimeouts) Object.assign(mock.lateTimeouts, patch.lateTimeouts);
  }, update);
}

async function releaseHeld(page: Page, command?: string) {
  await page.evaluate((expected) => {
    const release = (
      window as unknown as { __batonReleaseHeld?: (command?: string) => void }
    ).__batonReleaseHeld;
    if (release) release(expected);
  }, command);
}

async function waitForHeldChooserCommand(page: Page, command: string) {
  await page.waitForFunction(
    (expected) =>
      (
        window as unknown as { __batonHeldChooserCommands?: string[] }
      ).__batonHeldChooserCommands?.includes(expected) === true,
    command,
    { timeout: 15000 },
  );
}

async function assertChooserLocked(page: Page, step: string) {
  await page
    .locator("[data-project-preview][data-state='blocked']")
    .waitFor({ timeout: 10000 });
  if ((await page.locator('[data-chooser-locked="true"]').count()) !== 1) {
    throw new Error(`${step} did not lock the chooser`);
  }
  const preview = (await page.locator("[data-project-preview]").textContent())?.trim();
  if (preview !== "Baton Helper is not responding.") {
    throw new Error(`${step} blocked copy is wrong: ${preview}`);
  }
  if ((await page.locator("[data-helper-setup]").count()) !== 0) {
    throw new Error(`${step} pushed the page back to helper setup`);
  }
  if (
    (await page.locator('[data-choose-project="true"]').count()) !== 1 ||
    (await page.locator('[data-surface="chooser"]').count()) !== 1
  ) {
    throw new Error(`${step} dropped the project chooser`);
  }
  if (
    (await page.locator(".workspace__status").getAttribute("data-state")) !==
    "connected"
  ) {
    throw new Error(`${step} flipped the host strip to unavailable`);
  }
  const controls = await page
    .locator(
      '.project-chooser [data-action="pick-project-folder"], .project-chooser [data-action="choose-project"], .project-chooser [data-action="start-without-folder"], .project-chooser input[name="projectPath"], .project-chooser [data-action="pick-recent-project"], .project-chooser [data-action="retry-chooser"]',
    )
    .evaluateAll((elements) =>
      elements.map((element) => {
        const control = element as HTMLInputElement | HTMLButtonElement;
        return {
          name:
            control.getAttribute("data-action") ??
            control.getAttribute("name") ??
            control.tagName.toLowerCase(),
          disabled: control.disabled,
        };
      }),
    );
  if (controls.length < 5) {
    throw new Error(`${step} chooser controls missing: ${JSON.stringify(controls)}`);
  }
  const clickable = controls.filter(
    (control) => !control.disabled && control.name !== "retry-chooser",
  );
  if (clickable.length > 0) {
    throw new Error(
      `${step} chooser controls stayed clickable while blocked: ${clickable
        .map((control) => control.name)
        .join(", ")}`,
    );
  }
  const retry = page.locator('[data-action="retry-chooser"]');
  if ((await retry.count()) !== 1) {
    throw new Error(`${step} blocked chooser must offer one retry action`);
  }
  if (await retry.isDisabled()) {
    throw new Error(`${step} chooser retry must be enabled while blocked`);
  }
  if (((await retry.textContent()) ?? "").trim() !== "Try again") {
    throw new Error(`${step} retry label is wrong: ${await retry.textContent()}`);
  }
}

async function retryLockedChooser(
  page: Page,
  expectSpinner: boolean,
  screenshotPath?: string,
) {
  const retry = page.locator('[data-action="retry-chooser"]');
  if (expectSpinner) {
    await setChooserMock(page, { hold: { status: 1 } });
  }
  await retry.click();
  if (expectSpinner) {
    await page.waitForFunction(
      () => {
        const button = document.querySelector('[data-action="retry-chooser"]');
        return (
          button?.getAttribute("aria-busy") === "true" &&
          button.querySelector("[data-spinner]") !== null
        );
      },
      undefined,
      { timeout: 5000, polling: 25 },
    );
    if (screenshotPath) await capture(page, screenshotPath);
    await releaseHeld(page);
  }
  await page.locator('[data-chooser-locked="false"]').waitFor({ timeout: 10000 });
  if ((await page.locator("[data-project-preview][data-state='blocked']").count()) !== 0) {
    throw new Error("chooser stayed blocked after a successful retry");
  }
  if ((await page.locator('[data-action="retry-chooser"]').count()) !== 0) {
    throw new Error("retry button stayed visible after recovery");
  }
  if (await page.locator('input[name="projectPath"]').isDisabled()) {
    throw new Error("chooser input stayed disabled after recovery");
  }
  try {
    await page.waitForFunction(
      () => document.querySelectorAll(".project-chooser [aria-busy='true']").length === 0,
      undefined,
      { timeout: 15000, polling: 100 },
    );
  } catch {
    throw new Error("chooser loading state stayed busy after retry");
  }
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
let savedProfile: string | null = null;
let savedContext: BrowserContext | null = null;
let savedBrowserCdp: import("playwright").CDPSession | undefined;
let savedThreadTransitionMs = 0;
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
  if (!matchesSurfaceTail(firstScreens, ["helper"])) {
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

  // Flicker regression: the reported sequence was a helper `profiles` timeout
  // followed by a `project-pick-folder` timeout. Install both mocks before the
  // helper finishes connecting so the `profiles` timeout lands during the
  // helper-to-chooser handoff, right where the reported flicker happened.
  await workspace.evaluate(() => {
    const runtime = chrome.runtime as unknown as {
      sendMessage: (...args: unknown[]) => Promise<unknown>;
    };
    const original = runtime.sendMessage.bind(chrome.runtime);
    (
      window as unknown as { __batonOrigTransport?: typeof original }
    ).__batonOrigTransport = original;
    const mock: ChooserMock = {
      timeouts: {
        profiles: 1,
        "project-pick-folder": 2,
        "project-choice": 0,
      },
      hold: {},
      lateTimeouts: {},
    };
    (
      window as unknown as { __batonChooserMock?: ChooserMock }
    ).__batonChooserMock = mock;
    const held: Array<{ command: string; release: () => void }> = [];
    const heldCommands: string[] = [];
    (
      window as unknown as {
        __batonHeldChooserCommands?: string[];
      }
    ).__batonHeldChooserCommands = heldCommands;
    (
      window as unknown as { __batonReleaseHeld?: (command?: string) => void }
    ).__batonReleaseHeld = (command?: string) => {
      const index = held.findIndex(
        (entry) => command === undefined || entry.command === command,
      );
      if (index < 0) return;
      const [entry] = held.splice(index, 1);
      heldCommands.splice(index, 1);
      if (entry) entry.release();
    };
    runtime.sendMessage = (async (...args: unknown[]) => {
      const payload = args[0] as
        | { type?: string; request?: { command?: string } }
        | undefined;
      const command =
        payload?.type === "baton-request" ? payload.request?.command : undefined;
      if (command) {
        const holdLeft = mock.hold[command] ?? 0;
        if (holdLeft > 0) {
          mock.hold[command] = holdLeft - 1;
          await new Promise<void>((resolve) => {
            held.push({ command, release: resolve });
            heldCommands.push(command);
          });
        }
        const late = mock.lateTimeouts[command];
        if (late && late.count > 0) {
          late.count -= 1;
          return new Promise((resolve) =>
            setTimeout(
              () =>
                resolve({
                  ok: false,
                  error: `Error: native host timed out (${command})`,
                }),
              late.delayMs,
            ),
          );
        }
        const remaining = mock.timeouts[command] ?? 0;
        if (remaining > 0) {
          mock.timeouts[command] = remaining - 1;
          return {
            ok: false,
            error: `Error: native host timed out (${command})`,
          };
        }
      }
      return original(...args);
    }) as typeof runtime.sendMessage;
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
  if (!matchesSurfaceTail(transitionScreens, ["helper", "chooser"])) {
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

  // The `profiles` timeout landed during the helper-to-chooser handoff. It
  // must leave the chooser up, the bridge connected, and no raw wording on the
  // page before the folder-picker timeouts are exercised.
  if ((await workspace.locator('[data-surface="chooser"]').count()) !== 1) {
    throw new Error("the profiles timeout changed the chooser surface");
  }
  if ((await workspace.locator("[data-helper-setup]").count()) !== 0) {
    throw new Error("the profiles timeout pushed the page back to helper setup");
  }
  const afterProfilesText = await workspace.evaluate(() => document.body.innerText);
  if (
    /native host timed out/i.test(afterProfilesText) ||
    /native host ping timed out/i.test(afterProfilesText)
  ) {
    throw new Error(`profiles timeout leaked raw wording: ${afterProfilesText}`);
  }
  // First timeout: the folder pick locks every chooser control and offers one
  // retry. The probe is deliberately slow so the spinner is observable.
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await assertChooserLocked(workspace, "folder-pick timeout 1");
  if (process.env.BATON_E2E_CHOOSER_BLOCKED_SCREENSHOT) {
    await capture(workspace, process.env.BATON_E2E_CHOOSER_BLOCKED_SCREENSHOT);
  }
  await retryLockedChooser(
    workspace,
    true,
    process.env.BATON_E2E_CHOOSER_PROBING_SCREENSHOT,
  );

  // Second timeout: same lock, immediate retry.
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await assertChooserLocked(workspace, "folder-pick timeout 2");
  await retryLockedChooser(workspace, false);

  // A background request that started before a lock and resolves successfully
  // must not clear the lock or pull the retry button out from under the
  // pointer: only Try again proves the helper is back.
  await setChooserMock(workspace, {
    timeouts: { "project-pick-folder": 1 },
    hold: { "project-list": 1 },
  });
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await assertChooserLocked(workspace, "background reply lock 1");
  await workspace.locator('[data-action="retry-chooser"]').click();
  await workspace
    .locator('[data-chooser-locked="false"]')
    .waitFor({ timeout: 10000 });
  await workspace
    .locator('.project-chooser .loading-line[aria-busy="true"]')
    .waitFor({ timeout: 5000 });
  await setChooserMock(workspace, { timeouts: { "project-pick-folder": 1 } });
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await assertChooserLocked(workspace, "background reply lock 2");
  await releaseHeld(workspace);
  await workspace
    .locator(".project-chooser .loading-line")
    .waitFor({ state: "detached", timeout: 10000 });
  await Bun.sleep(150);
  await assertChooserLocked(workspace, "background reply cleared the lock");
  await retryLockedChooser(workspace, false);

  // A timeout from a request that started before a successful retry must not
  // re-lock the chooser when it finally lands: the folder preview and the
  // select-folder reply are held, the preview times out only once the picker
  // request is in flight, and its recovery advances the epoch before the
  // picker reply lands stale. It stays on the action as one visible plain
  // error with idle controls.
  await setChooserMock(workspace, {
    hold: { "project-choice": 1, "project-pick-folder": 1 },
  });
  await workspace
    .locator('input[name="projectPath"]')
    .fill("/tmp/baton-late-timeout");
  await waitForHeldChooserCommand(workspace, "project-choice");
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await waitForHeldChooserCommand(workspace, "project-pick-folder");
  await setChooserMock(workspace, { timeouts: { "project-choice": 1 } });
  await releaseHeld(workspace, "project-choice");
  await assertChooserLocked(workspace, "stale timeout setup");
  await workspace.locator('[data-action="retry-chooser"]').click();
  await workspace
    .locator('[data-chooser-locked="false"]')
    .waitFor({ timeout: 10000 });
  await workspace
    .locator("[data-project-preview][data-state='create']")
    .waitFor({ timeout: 15000 });
  await setChooserMock(workspace, { timeouts: { "project-pick-folder": 1 } });
  await releaseHeld(workspace, "project-pick-folder");
  await workspace.waitForFunction(
    () =>
      document
        .querySelector(".project-chooser")
        ?.getAttribute("data-chooser-action") === "error",
    undefined,
    { timeout: 15000 },
  );
  await workspace.waitForFunction(
    () =>
      document.querySelectorAll(".project-chooser [aria-busy='true']").length ===
      0,
    undefined,
    { timeout: 15000, polling: 100 },
  );
  if ((await workspace.locator('[data-chooser-locked="true"]').count()) !== 0) {
    throw new Error("a stale timeout re-locked the chooser after recovery");
  }
  if ((await workspace.locator("[data-project-preview][data-state='blocked']").count()) !== 0) {
    throw new Error("a stale timeout put the helper error back on the chooser");
  }
  const staleFailure = await workspace.evaluate(() => {
    const section = document.querySelector(".project-chooser");
    const preview = section?.querySelector("[data-project-preview]");
    const pick = section?.querySelector<HTMLButtonElement>(
      '[data-action="pick-project-folder"]',
    );
    const open = section?.querySelector<HTMLButtonElement>(
      '[data-action="choose-project"]',
    );
    return {
      state: section?.getAttribute("data-chooser-action") ?? null,
      kind: section?.getAttribute("data-chooser-action-kind") ?? null,
      previewState: preview?.getAttribute("data-state") ?? null,
      previewText: preview?.textContent?.trim() ?? null,
      pickDisabled: pick?.disabled ?? null,
      pickBusy: pick?.getAttribute("aria-busy") ?? null,
      pickSpinner: pick?.querySelector("[data-spinner]") !== null,
      openDisabled: open?.disabled ?? null,
      openLabel: open?.textContent?.trim() ?? null,
    };
  });
  if (
    staleFailure.state !== "error" ||
    staleFailure.kind !== "pick" ||
    staleFailure.previewState !== "error" ||
    staleFailure.previewText !== "Baton Helper is not responding." ||
    staleFailure.pickDisabled !== false ||
    staleFailure.pickBusy !== null ||
    staleFailure.pickSpinner ||
    staleFailure.openDisabled !== false ||
    staleFailure.openLabel !== "Create project"
  ) {
    throw new Error(
      `a stale timeout did not leave one visible retry: ${JSON.stringify(staleFailure)}`,
    );
  }
  // A picker timeout that lands while the recovery probe is still in flight
  // is saved on the action, and the successful probe keeps it: the chooser
  // unlocks showing the plain error with idle controls for the retry.
  await setChooserMock(workspace, {
    hold: { "project-choice": 1, "project-pick-folder": 1 },
  });
  await workspace
    .locator('input[name="projectPath"]')
    .fill("/tmp/baton-picker-during-recovery");
  await waitForHeldChooserCommand(workspace, "project-choice");
  await workspace.locator('[data-action="pick-project-folder"]').click();
  await waitForHeldChooserCommand(workspace, "project-pick-folder");
  await setChooserMock(workspace, { timeouts: { "project-choice": 1 } });
  await releaseHeld(workspace, "project-choice");
  await assertChooserLocked(workspace, "picker timeout during recovery setup");
  await setChooserMock(workspace, { hold: { status: 1 } });
  await workspace.locator('[data-action="retry-chooser"]').click();
  await waitForHeldChooserCommand(workspace, "status");
  await setChooserMock(workspace, { timeouts: { "project-pick-folder": 1 } });
  await releaseHeld(workspace, "project-pick-folder");
  await workspace.waitForFunction(
    () =>
      document
        .querySelector(".project-chooser")
        ?.getAttribute("data-chooser-action") === "error",
    undefined,
    { timeout: 15000 },
  );
  await releaseHeld(workspace, "status");
  await workspace
    .locator('[data-chooser-locked="false"]')
    .waitFor({ timeout: 10000 });
  await workspace.waitForFunction(
    () => {
      const open = document.querySelector<HTMLButtonElement>(
        '[data-action="choose-project"]',
      );
      return (
        open?.disabled === false &&
        open.textContent?.trim() === "Create project"
      );
    },
    undefined,
    { timeout: 15000 },
  );
  await workspace.waitForFunction(
    () =>
      document.querySelectorAll(".project-chooser [aria-busy='true']").length ===
      0,
    undefined,
    { timeout: 15000, polling: 100 },
  );
  const recoveryFailure = await workspace.evaluate(() => {
    const section = document.querySelector(".project-chooser");
    const preview = section?.querySelector("[data-project-preview]");
    const pick = section?.querySelector<HTMLButtonElement>(
      '[data-action="pick-project-folder"]',
    );
    return {
      locked: document
        .querySelector("[data-chooser-locked]")
        ?.getAttribute("data-chooser-locked"),
      state: section?.getAttribute("data-chooser-action") ?? null,
      kind: section?.getAttribute("data-chooser-action-kind") ?? null,
      previewState: preview?.getAttribute("data-state") ?? null,
      previewText: preview?.textContent?.trim() ?? null,
      pickDisabled: pick?.disabled ?? null,
      pickBusy: pick?.getAttribute("aria-busy") ?? null,
      raw: /native host timed out/i.test(document.body.innerText),
    };
  });
  if (
    recoveryFailure.locked !== "false" ||
    recoveryFailure.state !== "error" ||
    recoveryFailure.kind !== "pick" ||
    recoveryFailure.previewState !== "error" ||
    recoveryFailure.previewText !== "Baton Helper is not responding." ||
    recoveryFailure.pickDisabled !== false ||
    recoveryFailure.pickBusy !== null ||
    recoveryFailure.raw
  ) {
    throw new Error(
      `a picker timeout during recovery did not stay visible: ${JSON.stringify(recoveryFailure)}`,
    );
  }
  const chooserText = await workspace.evaluate(() => document.body.innerText);
  if (
    /native host timed out/i.test(chooserText) ||
    /native host ping timed out/i.test(chooserText)
  ) {
    throw new Error(`raw transport wording leaked into the chooser: ${chooserText}`);
  }
  if (chooserText.includes("Loading projects...")) {
    throw new Error("recent project loading never settled after the timeouts");
  }
  await assertBusyStatesHaveSpinners(workspace);
  const timeoutScreens = await screenHistory(workspace);
  if (!matchesSurfaceTail(timeoutScreens, ["helper", "chooser"])) {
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

  // Saved-thread missing-manifest regression: a restored thread used to bypass
  // the helper screen because the helper only owned the chooser and landing
  // surfaces. With a thread in browser storage and no manifest, the helper
  // must still own the surface, and a real status probe must open the saved
  // workspace in place once the installer registers the host.
  const seededThread = await workspace.evaluate(async () => {
    type Reply = {
      ok?: boolean;
      error?: string;
      response?: {
        ok?: boolean;
        result?: unknown;
        error?: { message?: string };
      };
    };
    const call = async (
      id: number,
      command: string,
      args: Record<string, unknown>,
    ) => {
      const reply = (await chrome.runtime.sendMessage({
        type: "baton-request",
        request: { v: 1, kind: "request", id, command, args },
      })) as Reply | null;
      if (reply?.ok !== true || reply.response?.ok !== true) {
        throw new Error(
          `${command} failed: ${reply?.error ?? reply?.response?.error?.message ?? "unknown"}`,
        );
      }
      return reply.response.result as Record<string, unknown>;
    };
    const scratch = (await call(8810, "project-scratch", {})) as {
      path?: string;
    };
    if (!scratch.path) throw new Error("project-scratch returned no path");
    const created = (await call(8811, "thread-create", {
      cwd: scratch.path,
      provider: "codex",
      title: "Saved thread smoke",
    })) as { thread?: Record<string, unknown> };
    if (!created.thread?.id) throw new Error("thread-create returned no thread");
    return created.thread;
  });
  if (
    !seededThread ||
    typeof seededThread !== "object" ||
    typeof (seededThread as { id?: unknown }).id !== "string"
  ) {
    throw new Error("failed to seed the saved-thread regression");
  }

  savedProfile = mkdtempSync(join(tmpdir(), "baton-saved-thread-profile-"));
  savedContext = await chromium.launchPersistentContext(savedProfile, {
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
  await savedContext.addInitScript(screenHistoryInit);
  await installBusyAudit(savedContext);
  const savedWorker =
    savedContext.serviceWorkers()[0] ??
    (await savedContext.waitForEvent("serviceworker", { timeout: 15000 }));
  const savedReady = await savedWorker.evaluate(async () => {
    if (!chrome.action.onClicked.hasListeners()) return false;
    await chrome.action.getTitle({});
    return true;
  });
  if (!savedReady) {
    throw new Error("saved-thread extension action listener is not ready");
  }
  await savedWorker.evaluate(async (thread) => {
    const cwd = (thread as { cwd?: unknown }).cwd;
    await chrome.storage.local.set({
      thread,
      defaultCwd: typeof cwd === "string" ? cwd : "",
      sidebarOpen: true,
    });
  }, seededThread);
  const savedExisting = savedContext.pages();
  const savedSeedPage = savedExisting[0] ?? (await savedContext.newPage());
  savedContext.on("page", watch);
  watch(savedSeedPage);
  const savedBrowser = savedContext.browser();
  if (!savedBrowser) throw new Error("saved-thread context has no browser");
  savedBrowserCdp = await savedBrowser.newBrowserCDPSession();
  const { targetInfos: savedTargets } = await savedBrowserCdp.send(
    "Target.getTargets",
    { filter: [{}] },
  );
  const savedTabTarget = savedTargets.find((target) => target.type === "tab");
  if (!savedTabTarget) throw new Error("no tab target for the saved-thread action");
  await savedBrowserCdp.send("Target.activateTarget", {
    targetId: savedTabTarget.targetId,
  });
  const savedWorkspacePromise = savedContext.waitForEvent("page", { timeout: 15000 });
  await savedBrowserCdp.send("Extensions.triggerAction", {
    id: extensionId,
    targetId: savedTabTarget.targetId,
  });
  const savedWorkspace = await savedWorkspacePromise;
  await savedWorkspace.waitForLoadState("domcontentloaded");
  await savedWorkspace.locator("[data-helper-setup]").waitFor({ timeout: 20000 });
  if ((await savedWorkspace.locator('[data-surface="helper"]').count()) !== 1) {
    throw new Error("saved thread escaped the helper surface");
  }
  const savedHelperScreens = await screenHistory(savedWorkspace);
  if (!matchesSurfaceTail(savedHelperScreens, ["helper"])) {
    throw new Error(
      `saved-thread helper flickered through: ${savedHelperScreens.join(" -> ") || "nothing"}`,
    );
  }
  const savedHelperText = await savedWorkspace.evaluate(() => document.body.innerText);
  if (savedHelperText.includes("Saved thread smoke")) {
    throw new Error("saved thread content rendered behind the helper screen");
  }
  await savedWorkspace.evaluate(() => {
    (window as unknown as { __batonSavedThreadNoReload?: string }).__batonSavedThreadNoReload =
      "kept";
  });
  const savedManifestAt = Date.now();
  writeNativeHostManifest(savedProfile);
  await savedWorkspace
    .locator('[data-surface="workspace"]')
    .waitFor({ timeout: 30000 });
  savedThreadTransitionMs = Date.now() - savedManifestAt;
  const savedMarker = await savedWorkspace.evaluate(
    () =>
      (window as unknown as { __batonSavedThreadNoReload?: string })
        .__batonSavedThreadNoReload,
  );
  if (savedMarker !== "kept") {
    throw new Error("saved-thread helper recovery reloaded the page");
  }
  await savedWorkspace
    .locator('.workspace__status[data-state="connected"]')
    .waitFor({ timeout: 15000 });
  await savedWorkspace.locator("h1", { hasText: "Saved thread smoke" }).waitFor({
    timeout: 15000,
  });
  const savedScreens = await screenHistory(savedWorkspace);
  if (!matchesSurfaceTail(savedScreens, ["helper", "workspace"])) {
    throw new Error(
      `saved-thread transition flickered through: ${savedScreens.join(" -> ")}`,
    );
  }
  const savedText = await savedWorkspace.evaluate(() => document.body.innerText);
  if (
    /native host timed out/i.test(savedText) ||
    /native host ping timed out/i.test(savedText)
  ) {
    throw new Error(`saved-thread recovery leaked raw transport wording: ${savedText}`);
  }
  await assertBusyStatesHaveSpinners(savedWorkspace);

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
      savedThreadTransitionMs,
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
    if (savedBrowserCdp) {
      await Promise.race([
        savedBrowserCdp.send("Browser.close").catch(() => undefined),
        new Promise<void>((resolve) => setTimeout(resolve, 3000)),
      ]);
    }
  } catch {
    // The saved-thread browser may already be gone after a failure.
  }
  try {
    if (savedContext) {
      await Promise.race([
        savedContext.close(),
        new Promise<void>((resolve) => setTimeout(resolve, 5000)),
      ]);
    }
  } catch {
    // A stopped service worker can keep Playwright's close pending.
  }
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
    if (savedProfile) rmSync(savedProfile, { recursive: true, force: true });
    rmSync(unpacked, { recursive: true, force: true });
    rmSync(batonHome, { recursive: true, force: true });
    rmSync(fakeBin, { recursive: true, force: true });
    rmSync(batonBinDir, { recursive: true, force: true });
  }
  process.exit(satisfied ? 0 : 1);
}
