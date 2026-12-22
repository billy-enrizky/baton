import { Database } from "bun:sqlite";
import { chromium } from "playwright";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const extensionRoot = join(import.meta.dirname, "..", "..");
const archive = join(extensionRoot, "baton-extension.zip");
const profile = mkdtempSync(join(tmpdir(), "baton-extension-profile-"));
const unpacked = mkdtempSync(join(tmpdir(), "baton-extension-unpacked-"));
const batonHome = join(mkdtempSync(join(tmpdir(), "baton-extension-home-")), "home");
const fakeBin = mkdtempSync(join(tmpdir(), "baton-fake-bin-"));
const projectDir = mkdtempSync(join(tmpdir(), "baton-extension-project-"));
const demoFile = join(projectDir, "demo.txt");
const errors: string[] = [];

copyFileSync(
  join(extensionRoot, "..", "scripts", "demo_fake_codex.py"),
  join(fakeBin, "codex"),
);
chmodSync(join(fakeBin, "codex"), 0o755);

const unpack = process.platform === "win32"
  ? Bun.spawnSync(["tar", "-xf", archive, "-C", unpacked])
  : Bun.spawnSync(["unzip", "-q", archive, "-d", unpacked]);
if (unpack.exitCode !== 0) {
  throw new Error(`failed to unpack ${archive}: ${unpack.stderr.toString()}`);
}

const batonBin =
  process.env.BATON_BIN ??
  (existsSync(join(extensionRoot, "..", "target", "debug", "baton"))
    ? join(extensionRoot, "..", "target", "debug", "baton")
    : "baton");
mkdirSync(batonHome, { recursive: true });
const host = Bun.spawn([batonBin, "serve"], {
  env: {
    ...process.env,
    BATON_HOME: batonHome,
    BATON_DEMO_FILE: demoFile,
    PATH: `${fakeBin}:${process.env.PATH ?? ""}`,
  },
  stdin: "pipe",
  stdout: "ignore",
  stderr: "inherit",
});
const socketPath = join(batonHome, "serve.sock");
const hostDeadline = Date.now() + 15000;
while (!existsSync(socketPath)) {
  if (host.exitCode !== null) throw new Error(`baton serve exited with ${host.exitCode}`);
  if (Date.now() > hostDeadline) throw new Error("baton serve did not create its socket");
  await Bun.sleep(25);
}

const context = await chromium.launchPersistentContext(profile, {
  channel: "chromium",
  headless: true,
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

  const nativeDir = join(profile, "NativeMessagingHosts");
  mkdirSync(nativeDir, { recursive: true });
  const wrapper = join(
    mkdtempSync(join(tmpdir(), "baton-native-host-")),
    process.platform === "win32" ? "native-host.cmd" : "native-host.sh",
  );
  if (process.platform === "win32") {
    writeFileSync(
      wrapper,
      `@echo off\r\nset BATON_HOME=${batonHome}\r\n"${batonBin}" native-host\r\n`,
    );
  } else {
    writeFileSync(
      wrapper,
      `#!/bin/sh\nBATON_HOME='${batonHome}' exec '${batonBin}' native-host\n`,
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
  await workspace.locator('[data-state="connected"]').waitFor({ timeout: 15000 });
  const firstStatus = await workspace.locator(".workspace__status").textContent();
  if (!existsSync(join(batonHome, "native-host", "credentials.json"))) {
    throw new Error("native host did not bootstrap its grant");
  }
  await workspace.locator('[data-harness="codex"]').waitFor({ timeout: 15000 });
  const harnessCount = await workspace.locator("[data-harness]").count();
  if (harnessCount < 6) throw new Error(`expected 6 harnesses, got ${harnessCount}`);
  await workspace.locator('[data-harness="codex"]').click();
  await workspace.locator('select[name="model"]').waitFor({ timeout: 15000 });
  const modelCount = await workspace.locator('select[name="model"] option').count();
  if (modelCount < 1) throw new Error("no models loaded for codex");
  await workspace.locator('input[name="apiKey"]').fill("test-key");
  await workspace.locator('[data-action="save-api-key"]').click();
  await workspace.waitForFunction(
    () => document.querySelector('[data-harness="codex"]')?.textContent?.includes("api"),
    undefined,
    { timeout: 15000 },
  );
  await workspace.locator('input[name="cwd"]').fill(projectDir);
  await workspace.locator('textarea[name="prompt"]').fill("Write the demo file");
  await workspace.locator('[data-action="send"]').click();
  await workspace
    .locator(".transcript")
    .getByText("rewrote the file")
    .waitFor({ timeout: 30000 });
  const demoLines = readFileSync(demoFile, "utf8").trim().split("\n").length;
  if (demoLines !== 60) throw new Error(`expected 60 demo lines, got ${demoLines}`);

  await workspace.locator('[data-action="open-terminal"]').click();
  await workspace.locator(".xterm").waitFor({ timeout: 15000 });
  await workspace.locator('.terminal-header [data-state="open"]').waitFor({ timeout: 15000 });
  await workspace.locator(".xterm").click();
  await workspace.keyboard.type("echo baton-pty-$((6*7))");
  await workspace.keyboard.press("Enter");
  await workspace.waitForFunction(
    () => document.querySelector(".xterm-rows")?.textContent?.includes("baton-pty-42"),
    undefined,
    { timeout: 15000 },
  );
  const ptyId = await workspace.evaluate(async () => {
    const stored = await chrome.storage.session.get("ptyId");
    return stored.ptyId as string;
  });

  await workspace.reload();
  await workspace.waitForLoadState("domcontentloaded");
  await workspace.locator('[data-state="connected"]').waitFor({ timeout: 15000 });
  const reloadedStatus = await workspace.locator(".workspace__status").textContent();
  await workspace.locator(".xterm").waitFor({ timeout: 15000 });
  // xterm pauses its DOM renderer while the terminal is off-screen.
  await workspace.locator(".xterm").scrollIntoViewIfNeeded();
  await workspace.locator('.terminal-header [data-state="open"]').waitFor({ timeout: 15000 });
  await workspace.waitForFunction(
    () => document.querySelector(".xterm-rows")?.textContent?.includes("baton-pty-42"),
    undefined,
    { timeout: 15000 },
  );
  const reloadedPtyId = await workspace.evaluate(async () => {
    const stored = await chrome.storage.session.get("ptyId");
    return stored.ptyId as string;
  });
  if (reloadedPtyId !== ptyId) throw new Error("pty session did not survive reload");
  await workspace.locator(".xterm").click();
  await workspace.keyboard.type("echo after-reload-$((2+3))");
  await workspace.keyboard.press("Enter");
  await workspace.waitForFunction(
    () => document.querySelector(".xterm-rows")?.textContent?.includes("after-reload-5"),
    undefined,
    { timeout: 15000 },
  );

  const db = new Database(join(batonHome, "baton.sqlite"), { readonly: true });
  const ptyActions = db
    .query("select action from audit_events where action like 'pty.%'")
    .all() as { action: string }[];
  db.close();
  if (!ptyActions.some((row) => row.action === "pty.open")) {
    throw new Error("missing pty.open audit row");
  }
  if (!ptyActions.some((row) => row.action === "pty.write")) {
    throw new Error("missing pty.write audit row");
  }

  if (errors.length > 0) throw new Error(`console errors: ${errors.join("; ")}`);
  console.log(
    JSON.stringify({
      headless: true,
      extensionId,
      workspaceUrl: workspace.url(),
      heading,
      firstStatus: firstStatus?.trim(),
      reloadedStatus: reloadedStatus?.trim(),
      harnessCount,
      modelCount,
      demoLines,
      turnCompleted: true,
      ptySession: ptyId,
      ptyAuditRows: ptyActions.length,
      consoleErrors: errors.length,
    }),
  );
} finally {
  await context.close();
  host.kill();
  await host.exited;
  rmSync(profile, { recursive: true, force: true });
  rmSync(unpacked, { recursive: true, force: true });
  rmSync(batonHome, { recursive: true, force: true });
  rmSync(fakeBin, { recursive: true, force: true });
  rmSync(projectDir, { recursive: true, force: true });
}
