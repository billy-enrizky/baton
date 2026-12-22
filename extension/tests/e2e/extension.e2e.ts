import { chromium } from "playwright";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const extensionRoot = join(import.meta.dirname, "..", "..");
const archive = join(extensionRoot, "baton-extension.zip");
const profile = mkdtempSync(join(tmpdir(), "baton-extension-profile-"));
const unpacked = mkdtempSync(join(tmpdir(), "baton-extension-unpacked-"));
const errors: string[] = [];

const unpack = process.platform === "win32"
  ? Bun.spawnSync(["tar", "-xf", archive, "-C", unpacked])
  : Bun.spawnSync(["unzip", "-q", archive, "-d", unpacked]);
if (unpack.exitCode !== 0) {
  throw new Error(`failed to unpack ${archive}: ${unpack.stderr.toString()}`);
}

const context = await chromium.launchPersistentContext(profile, {
  channel: "chromium",
  headless: true,
  args: [
    `--disable-extensions-except=${unpacked}`,
    `--load-extension=${unpacked}`,
    "--no-first-run",
    "--no-default-browser-check",
  ],
  ignoreDefaultArgs: ["--disable-extensions"],
});

function watch(page: import("playwright").Page) {
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("pageerror", (error) => errors.push(error.message));
}

try {
  const worker =
    context.serviceWorkers()[0] ??
    (await context.waitForEvent("serviceworker", { timeout: 15000 }));
  const extensionId = new URL(worker.url()).host;
  const actionReady = await worker.evaluate(async () => {
    if (!chrome.action.onClicked.hasListeners()) return false;
    await chrome.action.getTitle({});
    return true;
  });
  if (!actionReady) throw new Error("extension action listener is not ready");

  const existingPages = context.pages();
  const page = existingPages[0] ?? (await context.newPage());
  await Promise.all(existingPages.slice(1).map((extra) => extra.close()));
  await page.bringToFront();
  watch(page);
  context.on("page", watch);

  const browser = context.browser();
  if (!browser) throw new Error("persistent context has no browser");
  const cdp = await browser.newBrowserCDPSession();
  const { targetInfos } = await cdp.send("Target.getTargets", { filter: [{}] });
  const tabTarget = targetInfos.find((target) => target.type === "tab");
  if (!tabTarget) {
    throw new Error(`no tab target for the action: ${JSON.stringify(targetInfos)}`);
  }

  await cdp.send("Target.activateTarget", { targetId: tabTarget.targetId });
  const workspacePromise = context.waitForEvent("page", { timeout: 15000 });
  await cdp.send("Extensions.triggerAction", {
    id: extensionId,
    targetId: tabTarget.targetId,
  });

  const workspace = await workspacePromise;
  await workspace.waitForLoadState("domcontentloaded");
  const heading = await workspace.locator("h1").textContent();
  if (heading !== "Baton") throw new Error(`unexpected heading: ${heading}`);
  const status = await workspace.locator(".workspace__status").textContent();
  if (!status?.includes("not connected")) {
    throw new Error(`unexpected status: ${status}`);
  }
  if (!worker.url().startsWith(`chrome-extension://${extensionId}/`)) {
    throw new Error(`unexpected worker: ${worker.url()}`);
  }
  if (errors.length > 0) throw new Error(`console errors: ${errors.join("; ")}`);
  console.log(
    JSON.stringify({
      headless: true,
      extensionId,
      workspaceUrl: workspace.url(),
      heading,
      status: status?.trim(),
      consoleErrors: errors.length,
    }),
  );
} finally {
  await context.close();
  rmSync(profile, { recursive: true, force: true });
  rmSync(unpacked, { recursive: true, force: true });
}
