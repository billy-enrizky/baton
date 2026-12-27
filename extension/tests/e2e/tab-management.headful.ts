import { chromium } from "playwright";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Drives the production extension directory (the one whose path hashes to the
// extension id the installer registers) in a real headful Chromium window.
// The packed test copy in extension.e2e.ts adds loopback host permission to a
// throwaway manifest; this run keeps the shipped manifest, so per-origin
// grants stay optional and rename checks the grant gate instead of bypassing
// it.

const extensionRoot = join(import.meta.dirname, "..", "..");
const extensionDir = realpathSync(
  process.env.BATON_TAB_EXTENSION_DIR ?? join(extensionRoot, "dist"),
);
const extensionId = (() => {
  const hex = createHash("sha256").update(extensionDir).digest("hex").slice(0, 32);
  return hex.replace(/[0-9a-f]/g, (char) =>
    String.fromCharCode(97 + Number.parseInt(char, 16)),
  );
})();
const expectedId = process.env.BATON_TAB_EXTENSION_ID ?? "agkhhihjjmlipdanapcnbkcfmoofphoe";
if (extensionId !== expectedId) {
  throw new Error(
    `extension dir ${extensionDir} hashes to ${extensionId}, not ${expectedId}; ` +
      "point BATON_TAB_EXTENSION_DIR at the installed extension directory",
  );
}
const workspaceUrl = `chrome-extension://${extensionId}/workspace.html`;
const configuredBin = process.env.BATON_BIN;
const localBin = join(extensionRoot, "..", "target", "debug", "baton");
const batonBin = configuredBin
  ? configuredBin.includes("/") || configuredBin.includes("\\")
    ? configuredBin
    : Bun.which(configuredBin)
  : existsSync(localBin)
    ? localBin
    : Bun.which("baton");
if (!batonBin) throw new Error("baton binary not found for the tab management run");

const profile = mkdtempSync(join(tmpdir(), "baton-tab-profile-"));
const batonHome = join(mkdtempSync(join(tmpdir(), "baton-tab-home-")), "home");
const localHome = mkdtempSync(join(tmpdir(), "baton-tab-user-"));
const projectDir = mkdtempSync(join(tmpdir(), "baton-tab-project-"));
writeFileSync(join(projectDir, "README.md"), "# Tab management fixture\n");
const errors: string[] = [];

const tabServer = Bun.serve({
  port: 0,
  fetch(request) {
    const url = new URL(request.url);
    return new Response(
      `<html><head><title>Tab fixture</title></head><body><h1>Tab fixture</h1><p>${url.pathname}${url.search}</p></body></html>`,
      { headers: { "content-type": "text/html" } },
    );
  },
});
const tabUrl = `http://127.0.0.1:${tabServer.port}/fixture`;

const forwardedEnv = {
  BATON_HOME: batonHome,
  HOME: localHome,
  XDG_CONFIG_HOME: join(localHome, ".config"),
  BATON_NATIVE_HOST_NO_AUTOSTART: "1",
  PATH: "/usr/bin:/bin",
};
const host = Bun.spawn([batonBin, "serve"], {
  env: { ...process.env, ...forwardedEnv },
  stdin: "pipe",
  stdout: "ignore",
  stderr: "inherit",
});
const socketPath = join(batonHome, "serve.sock");
{
  const deadline = Date.now() + 15000;
  while (!existsSync(socketPath)) {
    if (host.exitCode !== null) throw new Error(`baton serve exited with ${host.exitCode}`);
    if (Date.now() > deadline) throw new Error("baton serve did not create its socket");
    await Bun.sleep(25);
  }
}

const nativeDir = join(profile, "NativeMessagingHosts");
mkdirSync(nativeDir, { recursive: true });
const shellQuote = (value: string) => `'${value.replace(/'/g, "'\\''")}'`;
const wrapper = join(mkdtempSync(join(tmpdir(), "baton-tab-native-")), "native-host.sh");
const exports = Object.entries(forwardedEnv)
  .map(([key, value]) => `${key}=${shellQuote(value)}\nexport ${key}`)
  .join("\n");
writeFileSync(wrapper, `#!/bin/sh\n${exports}\nexec ${shellQuote(batonBin)} native-host\n`);
chmodSync(wrapper, 0o755);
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

const executablePath = process.env.BATON_CHROME_EXECUTABLE;
const context = await chromium.launchPersistentContext(profile, {
  ...(executablePath ? { executablePath } : { channel: "chromium" }),
  headless: false,
  viewport: { width: 1280, height: 900 },
  args: [
    `--disable-extensions-except=${extensionDir}`,
    `--load-extension=${extensionDir}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--use-mock-keychain",
    "--password-store=basic",
  ],
  ignoreDefaultArgs: ["--disable-extensions"],
});

function watch(page: import("playwright").Page) {
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("pageerror", (error) => errors.push(error.message));
}

async function waitForAsyncCondition<Arg>(
  page: import("playwright").Page,
  predicate: (arg: Arg) => Promise<boolean>,
  arg: Arg,
  label: string,
  timeoutMs = 15000,
) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await page.evaluate(predicate as (value: unknown) => Promise<boolean>, arg)) return;
    await Bun.sleep(50);
  }
  throw new Error(`timed out waiting for ${label}`);
}

async function waitForUndoClear(page: import("playwright").Page) {
  await page.waitForFunction(
    () => document.querySelectorAll(".undo-bar").length === 0,
    undefined,
    { timeout: 15000 },
  );
}

const screenshotDir = process.env.BATON_TAB_SCREENSHOT_DIR;
async function shot(page: import("playwright").Page, name: string) {
  if (!screenshotDir) return;
  mkdirSync(screenshotDir, { recursive: true });
  await page.screenshot({ path: join(screenshotDir, `${name}.png`) });
}
const measurements: Record<string, number> = {};
try {
  const page = context.pages()[0] ?? (await context.newPage());
  watch(page);
  context.on("page", watch);
  await page.goto(workspaceUrl);
  await page.waitForLoadState("domcontentloaded");
  const openedUrl = page.url();
  if (openedUrl !== workspaceUrl) {
    throw new Error(`page opened at ${openedUrl}, expected ${workspaceUrl}`);
  }
  await page.locator('[data-state="connected"]').waitFor({ timeout: 15000 });

  await page.locator('input[name="projectPath"]').fill(projectDir);
  await page.waitForFunction(
    () =>
      document
        .querySelector("[data-project-preview]")
        ?.getAttribute("data-state") === "existing",
    undefined,
    { timeout: 15000 },
  );
  await page.locator('[data-action="choose-project"]').click();
  await page.locator("[data-session-settings]").waitFor({ timeout: 15000 });
  await page.locator('[data-rail="browser"]').click();
  await page.locator('[data-action="read-tabs"]').waitFor({ timeout: 15000 });

  const fixturePage = await context.newPage();
  watch(fixturePage);
  await fixturePage.goto(`${tabUrl}?headful=1`);
  await fixturePage.bringToFront();
  await page.bringToFront();

  const listStarted = Date.now();
  await page.locator('[data-action="read-tabs"]').click();
  await page.locator(".tab-list .tab-row").first().waitFor({ timeout: 15000 });
  measurements.listMs = Date.now() - listStarted;
  const listed = await page.locator(".tab-list .tab-row").count();
  if (listed < 2) throw new Error(`read tabs listed only ${listed} rows`);
  await shot(page, "tab-management-list");

  const workspaceTabId = await page.evaluate(async () => {
    const current = await chrome.tabs.getCurrent();
    if (current?.id === undefined) throw new Error("workspace tab not found");
    return current.id;
  });
  const fixtureTabId = await page.evaluate(async (url) => {
    const tabs = await chrome.tabs.query({});
    return tabs.find((tab) => tab.url === url)?.id ?? null;
  }, `${tabUrl}?headful=1`);
  if (fixtureTabId === null) throw new Error("fixture tab was not listed");

  const createStarted = Date.now();
  await page.locator('[data-action="new-tab"]').click();
  let createdId: number | null = null;
  const createDeadline = Date.now() + 15000;
  while (Date.now() < createDeadline && createdId === null) {
    createdId = await page.evaluate(async (known) => {
      const tabs = await chrome.tabs.query({});
      return tabs.find((tab) => tab.id !== undefined && !known.includes(tab.id))?.id ?? null;
    }, [workspaceTabId, fixtureTabId]);
    if (createdId === null) await Bun.sleep(50);
  }
  if (createdId === null) throw new Error("new tab action did not create a tab");
  measurements.createMs = Date.now() - createStarted;
  await page.bringToFront();
  await page.locator(".undo-bar").waitFor({ timeout: 15000 });
  await page.locator('[data-action="undo-tab-action"]').click();
  await waitForUndoClear(page);
  await waitForAsyncCondition(
    page,
    async (id) => {
      try {
        await chrome.tabs.get(id);
        return false;
      } catch {
        return true;
      }
    },
    createdId,
    "new tab undo to close the tab",
  );

  await page.locator('[data-action="read-tabs"]').click();
  const fixtureRow = page.locator(`[data-tab-id="${fixtureTabId}"]`);
  await fixtureRow.locator('[data-action="focus-tab"]').click();
  await waitForAsyncCondition(
    page,
    async (id) => (await chrome.tabs.get(id)).active === true,
    fixtureTabId,
    "focus tab switch",
  );
  await page.locator('[data-action="undo-tab-action"]').dispatchEvent("click");
  await waitForUndoClear(page);
  await waitForAsyncCondition(
    page,
    async ({ workspaceId, focusedId }) => {
      const workspaceTab = await chrome.tabs.get(workspaceId);
      const focusedTab = await chrome.tabs.get(focusedId);
      return workspaceTab.active === true && focusedTab.active === false;
    },
    { workspaceId: workspaceTabId, focusedId: fixtureTabId },
    "focus undo to reactivate the workspace tab",
  );

  await page.bringToFront();
  await page.locator('[data-action="read-tabs"]').click();
  await fixtureRow.locator('[data-action="tab-more"]').selectOption("navigate");
  const navigateInput = fixtureRow.locator('input[name="navigateTab"]');
  await navigateInput.waitFor({ timeout: 15000 });
  const navigateTo = `${tabUrl}?headful=moved`;
  await navigateInput.fill(navigateTo);
  await fixtureRow.locator('[data-action="confirm-navigate"]').click();
  await waitForAsyncCondition(
    page,
    async ({ id, url }) => {
      const tab = await chrome.tabs.get(id);
      return tab.url === url || tab.pendingUrl === url;
    },
    { id: fixtureTabId, url: navigateTo },
    "tab navigate",
  );
  await page.locator('[data-action="undo-tab-action"]').click();
  await waitForUndoClear(page);
  await waitForAsyncCondition(
    page,
    async ({ id, url }) => (await chrome.tabs.get(id)).url === url,
    { id: fixtureTabId, url: `${tabUrl}?headful=1` },
    "tab navigate undo",
  );

  // The shipped manifest keeps loopback host permission optional, so rename
  // must refuse with the grant hint instead of scripting the page silently.
  await page.locator('[data-action="read-tabs"]').click();
  await fixtureRow.locator('[data-action="tab-more"]').selectOption("rename");
  const renameInput = fixtureRow.locator('input[name="renameTab"]');
  await renameInput.waitFor({ timeout: 15000 });
  await renameInput.fill("Renamed fixture");
  await fixtureRow.locator('[data-action="confirm-rename"]').click();
  await page.locator(".workspace__error").waitFor({ timeout: 15000 });
  const renameError = await page.locator(".workspace__error").textContent();
  if (!renameError?.includes("Grant http://127.0.0.1")) {
    throw new Error(`rename did not report the grant gate: ${renameError}`);
  }
  await shot(page, "tab-management-rename-grant");
  const titleAfterRefusal = await page.evaluate(
    async (id) => (await chrome.tabs.get(id)).title,
    fixtureTabId,
  );
  if (titleAfterRefusal !== "Tab fixture") {
    throw new Error(`rename changed the title without a grant: ${titleAfterRefusal}`);
  }
  await fixtureRow.locator('[data-action="grant-rename-tab"]').waitFor({ timeout: 15000 });
  await fixtureRow.locator('[data-action="cancel-rename"]').click();

  const closeStarted = Date.now();
  await fixtureRow.locator('[data-action="close-tab"]').click();
  await fixtureRow.locator('[data-action="confirm-close"]').click();
  await waitForAsyncCondition(
    page,
    async (id) => {
      try {
        await chrome.tabs.get(id);
        return false;
      } catch {
        return true;
      }
    },
    fixtureTabId,
    "confirmed tab close",
  );
  measurements.closeMs = Date.now() - closeStarted;
  await page.locator('[data-action="undo-tab-action"]').click();
  await waitForUndoClear(page);
  await waitForAsyncCondition(
    page,
    async (url) => {
      const tabs = await chrome.tabs.query({});
      return tabs.some((tab) => tab.url === url);
    },
    `${tabUrl}?headful=1`,
    "closed tab undo restore",
  );

  const multiOne = await context.newPage();
  const multiTwo = await context.newPage();
  watch(multiOne);
  watch(multiTwo);
  const multiUrlOne = `${tabUrl}?headful=multi1`;
  const multiUrlTwo = `${tabUrl}?headful=multi2`;
  await multiOne.goto(multiUrlOne);
  await multiTwo.goto(multiUrlTwo);
  await page.bringToFront();
  await page.locator('[data-action="read-tabs"]').click();
  const multiIds = await page.evaluate(async (urls) => {
    const tabs = await chrome.tabs.query({});
    return urls.map((url) => tabs.find((tab) => tab.url === url)?.id ?? null);
  }, [multiUrlOne, multiUrlTwo]);
  if (multiIds.some((id) => id === null)) {
    throw new Error(`multi close fixtures were not listed: ${JSON.stringify(multiIds)}`);
  }
  for (const id of multiIds) {
    await page.locator(`[data-tab-id="${id}"] [data-action="select-tab"]`).check();
  }
  await page.locator('[data-action="close-selected"]').click();
  const preview = await page.locator('.undo-bar[role="alert"]').textContent();
  if (!preview?.includes("Close 2 tabs in window")) {
    throw new Error(`close selected preview is wrong: ${preview}`);
  }
  await shot(page, "tab-management-close-preview");
  await page.locator('[data-action="confirm-close-selected"]').click();
  await waitForAsyncCondition(
    page,
    async (ids) => {
      const tabs = await chrome.tabs.query({});
      return ids.every((id) => !tabs.some((tab) => tab.id === id));
    },
    multiIds,
    "close selected tabs removal",
  );
  const closeSelectedLabel = await page.locator(".undo-bar").textContent();
  if (!closeSelectedLabel?.includes("Closed 2 tabs")) {
    throw new Error(`close selected label is wrong: ${closeSelectedLabel}`);
  }
  await page.locator('[data-action="undo-tab-action"]').click();
  await waitForUndoClear(page);
  await waitForAsyncCondition(
    page,
    async (urls) => {
      const tabs = await chrome.tabs.query({});
      return urls.every((url) => tabs.some((tab) => tab.url === url));
    },
    [multiUrlOne, multiUrlTwo],
    "close selected undo restore",
  );

  if (errors.length > 0) throw new Error(`console errors: ${JSON.stringify(errors)}`);
  console.log(
    JSON.stringify(
      {
        extensionId,
        workspaceUrl,
        headless: false,
        listed,
        measurements,
        consoleErrors: errors.length,
      },
      null,
      2,
    ),
  );
} finally {
  try {
    host.kill();
  } catch {
    // Already gone.
  }
  await context.close().catch(() => undefined);
  tabServer.stop(true);
  for (const dir of [profile, localHome, projectDir, join(batonHome, "..")]) {
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch {
      // Best effort cleanup.
    }
  }
}
