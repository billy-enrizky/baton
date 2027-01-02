import { describe, expect, test } from "bun:test";
import {
  INITIAL_OPEN_BROWSER_SETUP,
  beginOpenBrowserEnsure,
  beginOpenBrowserInstall,
  beginOpenBrowserStatus,
  cancelOpenBrowserEnsure,
  isOpenBrowserEnsureCurrent,
  isOpenBrowserInstallCurrent,
  isOpenBrowserStatusCurrent,
  mergeOpenBrowserEnsureStatus,
  mergeOpenBrowserInstallStatus,
  openBrowserCheckFailed,
  openBrowserEnsureNotice,
  openBrowserEnsureSettled,
  openBrowserInstallDone,
  openBrowserInstallFailed,
  openBrowserInstallNotice,
  openBrowserInstallView,
  openBrowserSetupView,
  openBrowserTargetLabel,
  retryOpenBrowserInstall,
  type OpenBrowserInstallPayload,
} from "../src/workspace/openBrowserSetup";
import type {
  OpenBrowserEnsureResult,
  OpenBrowserInstallResult,
  OpenBrowserStatus,
} from "../src/workspace/catalog";

const cliPayload: OpenBrowserInstallPayload = {
  kind: "cli",
  target: "claude",
  cwd: "/tmp/project",
};

const mcpPayload: OpenBrowserInstallPayload = {
  kind: "mcp",
  target: "codex",
  cwd: "/tmp/project",
};

const skillsPayload: OpenBrowserInstallPayload = {
  kind: "skills",
  target: "claude",
  cwd: "/tmp/project",
};

const okNotice = { tone: "ok" as const, message: "OpenBrowser CLI installed." };

describe("OpenBrowser setup state machine", () => {
  test("starts idle with no spinner, notice, or failure", () => {
    const view = openBrowserSetupView(INITIAL_OPEN_BROWSER_SETUP);
    expect(view.ensure).toEqual({ busy: false, message: null, failed: false });
    expect(view.install.cli).toEqual({ busy: false, notice: null, failure: null });
    expect(view.install.mcp).toEqual({ busy: false, notice: null, failure: null });
    expect(view.install.skills).toEqual({ busy: false, notice: null, failure: null });
  });

  test("starts one boot ensure run and drops a second begin", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    expect(run.started).toBe(true);
    expect(run.requestId).toBe(1);
    expect(run.state.ensure.phase).toBe("running");
    expect(openBrowserSetupView(run.state).ensure).toEqual({
      busy: true,
      message: null,
      failed: false,
    });
    const again = beginOpenBrowserEnsure(run.state);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(run.state);
  });

  test("a settled ensure run shows its message and clears the spinner", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const done = openBrowserEnsureSettled(run.state, run.requestId!, {
      tone: "ok",
      message: "OpenBrowser CLI and MCP are ready.",
    });
    expect(openBrowserSetupView(done).ensure).toEqual({
      busy: false,
      message: "OpenBrowser CLI and MCP are ready.",
      failed: false,
    });
    expect(isOpenBrowserEnsureCurrent(done, run.requestId!)).toBe(false);
  });

  test("a failed ensure run keeps its plain error without a failure retry payload", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const failed = openBrowserEnsureSettled(run.state, run.requestId!, {
      tone: "error",
      message: "Could not add OpenBrowser to Codex.",
    });
    expect(openBrowserSetupView(failed).ensure).toEqual({
      busy: false,
      message: "Could not add OpenBrowser to Codex.",
      failed: true,
    });
    expect(openBrowserSetupView(failed).install.cli.failure).toBeNull();
  });

  test("a stale ensure reply is dropped before it paints a message", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const stale = openBrowserEnsureSettled(run.state, run.requestId! + 7, {
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    expect(stale).toBe(run.state);
    expect(openBrowserSetupView(stale).ensure.busy).toBe(true);
  });

  test("a manual install supersedes the boot ensure and its late reply paints nothing", () => {
    const ensure = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const install = beginOpenBrowserInstall(ensure.state, cliPayload);
    expect(install.started).toBe(true);
    expect(openBrowserSetupView(install.state).ensure.busy).toBe(false);
    expect(isOpenBrowserEnsureCurrent(install.state, ensure.requestId!)).toBe(false);
    const late = openBrowserEnsureSettled(install.state, ensure.requestId!, {
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    expect(late).toBe(install.state);
    expect(openBrowserSetupView(late).ensure).toEqual({
      busy: false,
      message: null,
      failed: false,
    });
    expect(openBrowserInstallView(late, "cli").busy).toBe(true);
  });

  test("a manual install clears a settled ensure line", () => {
    const ensure = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const settled = openBrowserEnsureSettled(ensure.state, ensure.requestId!, {
      tone: "ok",
      message: "OpenBrowser CLI and MCP are ready.",
    });
    const install = beginOpenBrowserInstall(settled, skillsPayload);
    expect(openBrowserSetupView(install.state).ensure.message).toBeNull();
  });

  test("starts one install per kind and drops a repeat click for a pending kind", () => {
    const first = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(openBrowserInstallView(first.state, "cli").busy).toBe(true);
    const repeat = beginOpenBrowserInstall(first.state, cliPayload);
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
  });

  test("two kinds install independently without clearing each other's spinner", () => {
    const cli = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    const skills = beginOpenBrowserInstall(cli.state, skillsPayload);
    expect(skills.started).toBe(true);
    const view = openBrowserSetupView(skills.state);
    expect(view.install.cli.busy).toBe(true);
    expect(view.install.skills.busy).toBe(true);
    expect(view.install.mcp.busy).toBe(false);
    expect(isOpenBrowserInstallCurrent(skills.state, "cli", cli.requestId!)).toBe(true);
    expect(isOpenBrowserInstallCurrent(skills.state, "skills", skills.requestId!)).toBe(true);
  });

  test("a done reply clears its spinner and shows its notice on that kind only", () => {
    const cli = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    const done = openBrowserInstallDone(cli.state, "cli", cli.requestId!, okNotice);
    expect(openBrowserInstallView(done, "cli")).toEqual({
      busy: false,
      notice: okNotice,
      failure: null,
    });
    expect(openBrowserInstallView(done, "skills").busy).toBe(false);
  });

  test("a stale done reply never clears a newer spinner", () => {
    const first = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    const staleState = openBrowserInstallFailed(
      first.state,
      "cli",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retry = retryOpenBrowserInstall(staleState, "cli");
    expect(retry).not.toBeNull();
    expect(retry!.requestId).toBeGreaterThan(first.requestId!);
    const late = openBrowserInstallDone(
      retry!.state,
      "cli",
      first.requestId!,
      okNotice,
    );
    expect(late).toBe(retry!.state);
    expect(openBrowserInstallView(late, "cli").busy).toBe(true);
  });

  test("a failed install clears its spinner and keeps the exact replay payload", () => {
    const install = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, mcpPayload);
    const failed = openBrowserInstallFailed(
      install.state,
      "mcp",
      install.requestId!,
      "Baton Helper is not responding.",
    );
    expect(openBrowserInstallView(failed, "mcp")).toEqual({
      busy: false,
      notice: null,
      failure: { message: "Baton Helper is not responding.", payload: mcpPayload },
    });
    const retry = retryOpenBrowserInstall(failed, "mcp");
    expect(retry).not.toBeNull();
    expect(retry!.payload).toEqual(mcpPayload);
    expect(openBrowserInstallView(retry!.state, "mcp").busy).toBe(true);
    expect(openBrowserInstallView(retry!.state, "mcp").failure).toBeNull();
  });

  test("a failed kind keeps its failure when another kind starts", () => {
    const install = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, mcpPayload);
    const failed = openBrowserInstallFailed(
      install.state,
      "mcp",
      install.requestId!,
      "Baton Helper is not responding.",
    );
    const skills = beginOpenBrowserInstall(failed, skillsPayload);
    expect(openBrowserInstallView(skills.state, "mcp").failure).toEqual({
      message: "Baton Helper is not responding.",
      payload: mcpPayload,
    });
    expect(openBrowserInstallView(skills.state, "skills").busy).toBe(true);
  });

  test("a new install for the same kind clears its own failure and notice", () => {
    const install = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    const done = openBrowserInstallDone(install.state, "cli", install.requestId!, okNotice);
    const again = beginOpenBrowserInstall(done, { ...cliPayload, cwd: "/tmp/other" });
    expect(again.started).toBe(true);
    expect(openBrowserInstallView(again.state, "cli").notice).toBeNull();
    expect(openBrowserInstallView(again.state, "cli").failure).toBeNull();
    expect(openBrowserInstallView(again.state, "cli").busy).toBe(true);
  });

  test("retry returns null for a kind that is not failed", () => {
    expect(retryOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, "cli")).toBeNull();
    const running = beginOpenBrowserInstall(INITIAL_OPEN_BROWSER_SETUP, cliPayload);
    expect(retryOpenBrowserInstall(running.state, "cli")).toBeNull();
  });

  test("an ensure reply that already settled stays put when a second late reply arrives", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const settled = openBrowserEnsureSettled(run.state, run.requestId!, {
      tone: "ok",
      message: "OpenBrowser CLI and MCP are ready.",
    });
    const late = openBrowserEnsureSettled(settled, run.requestId!, {
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    expect(late).toBe(settled);
  });

  test("a failed boot check records a plain error before any ensure run", () => {
    const failed = openBrowserCheckFailed(
      INITIAL_OPEN_BROWSER_SETUP,
      "Baton Helper is not responding.",
    );
    expect(openBrowserSetupView(failed).ensure).toEqual({
      busy: false,
      message: "Baton Helper is not responding.",
      failed: true,
    });
    expect(beginOpenBrowserEnsure(failed).started).toBe(false);
  });

  test("cancelling a running ensure settles it back to idle so a fresh boot can start", () => {
    const run = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const cancelled = cancelOpenBrowserEnsure(run.state, run.requestId!);
    expect(openBrowserSetupView(cancelled).ensure).toEqual({
      busy: false,
      message: null,
      failed: false,
    });
    expect(isOpenBrowserEnsureCurrent(cancelled, run.requestId!)).toBe(false);
    const late = openBrowserEnsureSettled(cancelled, run.requestId!, {
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    expect(late).toBe(cancelled);
    const fresh = beginOpenBrowserEnsure(cancelled);
    expect(fresh.started).toBe(true);
    expect(fresh.requestId).toBe(cancelled.seq + 1);
    expect(openBrowserSetupView(fresh.state).ensure.busy).toBe(true);
  });

  test("cancelling an older ensure id leaves the current ensure alone", () => {
    const first = beginOpenBrowserEnsure(INITIAL_OPEN_BROWSER_SETUP);
    const cancelled = cancelOpenBrowserEnsure(first.state, first.requestId!);
    const fresh = beginOpenBrowserEnsure(cancelled);
    const afterOld = cancelOpenBrowserEnsure(fresh.state, first.requestId!);
    expect(afterOld).toBe(fresh.state);
    expect(isOpenBrowserEnsureCurrent(fresh.state, fresh.requestId!)).toBe(true);
    expect(openBrowserSetupView(afterOld).ensure.busy).toBe(true);
  });

  test("only the newest status snapshot request stays current", () => {
    const first = beginOpenBrowserStatus(INITIAL_OPEN_BROWSER_SETUP);
    expect(first.requestId).toBe(1);
    expect(first.state.statusSeq).toBe(1);
    expect(isOpenBrowserStatusCurrent(first.state, first.requestId)).toBe(true);
    expect(isOpenBrowserStatusCurrent(first.state, 0)).toBe(false);
    const second = beginOpenBrowserStatus(first.state);
    expect(second.requestId).toBe(2);
    expect(second.state.statusSeq).toBe(2);
    expect(isOpenBrowserStatusCurrent(second.state, first.requestId)).toBe(false);
    expect(isOpenBrowserStatusCurrent(second.state, second.requestId)).toBe(true);
  });
});

describe("OpenBrowser status merge", () => {
  const notInstalled: OpenBrowserStatus = {
    cli: { installed: false, path: null, version: null },
    installers: { uv: false, pipx: false, pip: false, python: "3.12.7", npx: true },
    mcp: [
      { target: "claude_project", configured: false },
      { target: "claude_global", configured: false },
      { target: "codex", configured: false },
      { target: "opencode", configured: false },
    ],
    skills_installed: false,
    star_url: "https://github.com/billy-enrizky/openbrowser-ai",
  };
  const ready: OpenBrowserStatus = {
    cli: { installed: true, path: "/tmp/openbrowser-ai", version: "openbrowser-ai 0.1.260" },
    installers: { uv: true, pipx: false, pip: false, python: "3.12.7", npx: true },
    mcp: [
      { target: "claude_project", configured: true },
      { target: "claude_global", configured: true },
      { target: "codex", configured: true },
      { target: "opencode", configured: true },
    ],
    skills_installed: true,
    star_url: "https://github.com/billy-enrizky/openbrowser-ai",
  };

  test("a CLI reply merges the CLI and its installers only", () => {
    const merged = mergeOpenBrowserInstallStatus(notInstalled, ready, cliPayload);
    expect(merged.cli).toEqual(ready.cli);
    expect(merged.installers).toEqual(ready.installers);
    expect(merged.mcp).toEqual(notInstalled.mcp);
    expect(merged.skills_installed).toBe(false);
  });

  test("a skills reply merges the skills flag only", () => {
    const merged = mergeOpenBrowserInstallStatus(notInstalled, ready, skillsPayload);
    expect(merged.skills_installed).toBe(true);
    expect(merged.cli).toEqual(notInstalled.cli);
    expect(merged.mcp).toEqual(notInstalled.mcp);
  });

  test("an MCP reply merges the one target it configured", () => {
    const merged = mergeOpenBrowserInstallStatus(notInstalled, ready, mcpPayload);
    expect(merged.mcp.find((entry) => entry.target === "codex")?.configured).toBe(true);
    expect(merged.mcp.find((entry) => entry.target === "claude_project")?.configured).toBe(false);
    expect(merged.cli).toEqual(notInstalled.cli);
    expect(merged.skills_installed).toBe(false);
  });

  test("a Claude project MCP reply maps claude to the project entry", () => {
    const merged = mergeOpenBrowserInstallStatus(notInstalled, ready, {
      ...mcpPayload,
      target: "claude",
    });
    expect(merged.mcp.find((entry) => entry.target === "claude_project")?.configured).toBe(true);
    expect(merged.mcp.find((entry) => entry.target === "claude_global")?.configured).toBe(false);
  });

  test("an MCP reply without the target entry leaves the status alone", () => {
    const reply: OpenBrowserStatus = {
      ...ready,
      mcp: ready.mcp.filter((entry) => entry.target !== "codex"),
    };
    expect(mergeOpenBrowserInstallStatus(notInstalled, reply, mcpPayload)).toBe(notInstalled);
  });

  test("a late kind reply never overwrites another kind's newer result", () => {
    const afterCli = mergeOpenBrowserInstallStatus(notInstalled, ready, cliPayload);
    const lateSkillsReply: OpenBrowserStatus = {
      ...ready,
      cli: notInstalled.cli,
      installers: notInstalled.installers,
    };
    const merged = mergeOpenBrowserInstallStatus(afterCli, lateSkillsReply, skillsPayload);
    expect(merged.cli).toEqual(ready.cli);
    expect(merged.installers).toEqual(ready.installers);
    expect(merged.skills_installed).toBe(true);
  });

  test("an ensure reply merges only the CLI and the targets it ran", () => {
    const merged = mergeOpenBrowserEnsureStatus(notInstalled, ready, [
      "claude_global",
      "codex",
      "opencode",
    ]);
    expect(merged.cli).toEqual(ready.cli);
    expect(merged.installers).toEqual(ready.installers);
    expect(merged.mcp.find((entry) => entry.target === "codex")?.configured).toBe(true);
    expect(merged.mcp.find((entry) => entry.target === "claude_global")?.configured).toBe(true);
    expect(merged.mcp.find((entry) => entry.target === "opencode")?.configured).toBe(true);
    expect(merged.mcp.find((entry) => entry.target === "claude_project")?.configured).toBe(false);
    expect(merged.skills_installed).toBe(false);
  });

  test("an ensure reply never undoes a manual skills result", () => {
    const afterSkills = mergeOpenBrowserInstallStatus(notInstalled, ready, skillsPayload);
    const lateEnsureReply: OpenBrowserStatus = { ...ready, skills_installed: false };
    const merged = mergeOpenBrowserEnsureStatus(afterSkills, lateEnsureReply, [
      "claude_global",
      "codex",
      "opencode",
    ]);
    expect(merged.skills_installed).toBe(true);
    expect(merged.cli).toEqual(ready.cli);
  });
});

describe("OpenBrowser notices", () => {
  test("labels the MCP targets in plain English", () => {
    expect(openBrowserTargetLabel("claude")).toBe("Claude project");
    expect(openBrowserTargetLabel("claude_global")).toBe("Claude global");
    expect(openBrowserTargetLabel("codex")).toBe("Codex");
    expect(openBrowserTargetLabel("opencode")).toBe("OpenCode");
    expect(openBrowserTargetLabel("other")).toBe("other");
  });

  test("a successful CLI install names the CLI", () => {
    const result: Pick<OpenBrowserInstallResult, "ok" | "already_configured" | "target"> = {
      ok: true,
      target: "claude",
    };
    expect(openBrowserInstallNotice(cliPayload, result)).toEqual({
      tone: "ok",
      message: "OpenBrowser CLI installed.",
    });
  });

  test("a successful MCP install names the target and its already-configured case", () => {
    const fresh = openBrowserInstallNotice(mcpPayload, {
      ok: true,
      already_configured: false,
      target: "codex",
    });
    expect(fresh).toEqual({ tone: "ok", message: "OpenBrowser connected to Codex." });
    const already = openBrowserInstallNotice(mcpPayload, {
      ok: true,
      already_configured: true,
      target: "codex",
    });
    expect(already).toEqual({
      tone: "ok",
      message: "OpenBrowser is already connected to Codex.",
    });
  });

  test("a successful skills install names the skills", () => {
    expect(
      openBrowserInstallNotice(skillsPayload, { ok: true, target: "claude" }),
    ).toEqual({ tone: "ok", message: "OpenBrowser skills installed." });
  });

  test("a failed install result is a plain error per kind", () => {
    expect(openBrowserInstallNotice(cliPayload, { ok: false })).toEqual({
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    expect(
      openBrowserInstallNotice(mcpPayload, { ok: false, target: "codex" }),
    ).toEqual({ tone: "error", message: "Could not add OpenBrowser to Codex." });
    expect(openBrowserInstallNotice(skillsPayload, { ok: false })).toEqual({
      tone: "error",
      message: "Could not install the OpenBrowser skills.",
    });
  });

  const ensureBase: Pick<OpenBrowserEnsureResult, "ok" | "cli" | "mcp"> = {
    ok: true,
    cli: { action: "present", ok: true, installed: true, output: null },
    mcp: [],
  };

  test("a ready ensure reply says CLI and MCP are ready", () => {
    expect(openBrowserEnsureNotice(ensureBase)).toEqual({
      tone: "ok",
      message: "OpenBrowser CLI and MCP are ready.",
    });
  });

  test("a failed ensure reply names the failed harnesses, not raw target ids", () => {
    const reply = {
      ok: false,
      cli: { action: "present", ok: true, installed: true, output: null },
      mcp: [
        { target: "claude_global", action: "present", ok: true },
        { target: "codex", action: "failed", ok: false, message: "permission denied" },
        { target: "opencode", action: "failed", ok: false, message: "no config dir" },
      ],
    };
    const notice = openBrowserEnsureNotice(reply);
    expect(notice).toEqual({
      tone: "error",
      message: "Could not add OpenBrowser to Codex, OpenCode.",
    });
    expect(notice.message).not.toContain("permission denied");
  });

  test("a failed ensure CLI names the CLI and both failures read as one sentence", () => {
    const cliOnly = openBrowserEnsureNotice({
      ok: false,
      cli: { action: "failed", ok: false, installed: false, output: "boom" },
      mcp: [],
    });
    expect(cliOnly).toEqual({
      tone: "error",
      message: "Could not install the OpenBrowser CLI.",
    });
    const both = openBrowserEnsureNotice({
      ok: false,
      cli: { action: "failed", ok: false, installed: false, output: "boom" },
      mcp: [{ target: "codex", action: "failed", ok: false, message: "boom" }],
    });
    expect(both).toEqual({
      tone: "error",
      message: "Could not install the OpenBrowser CLI or add it to Codex.",
    });
  });
});
