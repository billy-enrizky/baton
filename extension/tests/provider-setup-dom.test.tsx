import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, createElement, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { Harness } from "../src/workspace/catalog";
import { ProviderSetup } from "../src/workspace/ProviderSetup";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
  pretendToBeVisual: true,
});
const previousDescriptors = new Map<string, PropertyDescriptor | undefined>();
function setGlobal(key: string, value: unknown) {
  if (!previousDescriptors.has(key)) {
    previousDescriptors.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
  }
  Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
}
setGlobal("window", dom.window);
setGlobal("document", dom.window.document);
setGlobal("navigator", dom.window.navigator);
setGlobal("ResizeObserver", class {
  observe() {}
  disconnect() {}
});
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
  configurable: true,
  writable: true,
  value: true,
});

afterAll(() => {
  for (const [key, descriptor] of previousDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else delete (globalThis as Record<string, unknown>)[key];
  }
});

type HostReply = { ok: boolean; result?: unknown; error?: string };
type Call = { command: string; args: Record<string, unknown> };
let handler: (command: string, args: Record<string, unknown>) => HostReply | Promise<HostReply>;
let calls: Call[] = [];

function installChrome() {
  setGlobal("chrome", {
      runtime: {
        sendMessage: async (message: {
          request: { command: string; args?: Record<string, unknown> };
        }) => {
          const { command, args = {} } = message.request;
          calls.push({ command, args });
          const reply = await handler(command, args);
          return reply.ok
            ? { ok: true, response: { ok: true, result: reply.result } }
            : {
                ok: true,
                response: { ok: false, error: { message: reply.error ?? "host error" } },
              };
        },
      },
  });
}

const AUTH_OPTIONS = {
  sources: [
    { id: "direct", label: "API key", providers: ["claude", "codex"], fields: ["key"], default_endpoints: {} },
    {
      id: "vercel",
      label: "Vercel AI Gateway",
      providers: ["claude", "codex"],
      fields: ["key", "endpoint"],
      default_endpoints: { claude: "https://ai-gateway.vercel.sh", codex: "https://ai-gateway.vercel.sh/v1" },
    },
    { id: "third-party", label: "LiteLLM", providers: ["claude", "codex"], fields: ["key", "endpoint", "model"], default_endpoints: {} },
  ],
  aws_profiles: ["work"],
  aws_default_region: "us-east-1",
  gcp_project: "demo-project",
  gcp_adc_present: true,
  keychain_available: true,
  env_file_path: "/tmp/home/secrets.env",
};

function harness(overrides: Partial<Harness> = {}): Harness {
  return {
    id: "claude",
    name: "Claude Code",
    kind: "builtin",
    binary: "claude",
    profile: "default",
    model: null,
    auth: {
      mode: "api",
      description: "API key",
      api_key_present: false,
      api_recipe_ready: true,
      vendor_login: true,
      api_key: true,
      custom_base_url: true,
    },
    effort: { supported: true, kind: "level", values: ["low", "high"] },
    ...overrides,
  };
}

async function flush() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

async function click(element: Element | null) {
  await act(async () => {
    element?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }));
  });
}

async function submitForm(form: Element | null) {
  await act(async () => {
    form?.dispatchEvent(new dom.window.Event("submit", { bubbles: true, cancelable: true }));
  });
}

async function waitFor<T>(
  probe: () => T | null | undefined | false,
  timeoutMs = 5000,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 100));
    });
    const value = probe();
    if (value) return value;
    if (Date.now() > deadline) throw new Error("Timed out waiting for the UI to update.");
  }
}

async function setValue(input: HTMLInputElement | HTMLSelectElement | null, value: string) {
  if (!input) return;
  await act(async () => {
    const proto =
      input instanceof dom.window.HTMLSelectElement
        ? dom.window.HTMLSelectElement.prototype
        : dom.window.HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
    setter?.call(input, value);
    input.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
    input.dispatchEvent(new dom.window.Event("change", { bubbles: true }));
  });
}

let root: Root | null = null;
let container: HTMLDivElement | null = null;

beforeEach(() => {
  calls = [];
  handler = (command) => {
    if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
    return { ok: true, result: {} };
  };
  installChrome();
  dom.window.open = (() => null) as typeof dom.window.open;
  container = dom.window.document.createElement("div");
  dom.window.document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount();
    });
  }
  container?.remove();
  root = null;
  container = null;
});

async function renderSetup(
  props: Partial<Parameters<typeof ProviderSetup>[0]> = {},
) {
  await act(async () => {
    root!.render(
      createElement(ProviderSetup, {
        harnesses: [harness()],
        profiles: null,
        onConnected: () => undefined,
        ...props,
      }),
    );
  });
  await flush();
}

describe("provider setup sheet", () => {
  test("an API key connection tests, saves, and reports the provider", async () => {
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "auth-test") {
        return { ok: true, result: { ok: true, status_code: 200, message: "OK", hint: "", models: [] } };
      }
      if (command === "auth-save") {
        return {
          ok: true,
          result: {
            provider: args.provider,
            profile: "default",
            mode: "api",
            source: "direct",
            storage: "env-file",
            activated: true,
            description: "API key",
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    expect(document.querySelector("[data-provider-setup='choose']")).not.toBeNull();
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    expect(document.querySelector("[data-provider-sheet='api-key']")).not.toBeNull();
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "sk-test");
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    await flush();
    const testCall = calls.find((call) => call.command === "auth-test");
    expect(testCall?.args).toEqual({ provider: "claude", source: "direct", key: "sk-test" });
    const saveCall = calls.find((call) => call.command === "auth-save");
    expect(saveCall?.args).toMatchObject({ provider: "claude", source: "direct", key: "sk-test", activate: true });
    expect(connected).toEqual(["claude"]);
    expect(document.querySelector("[data-provider-feedback='ok']")?.textContent).toContain("Connected.");
  });

  test("shows a spinner while the connection test is in flight", async () => {
    let resolveTest: ((reply: HostReply) => void) | null = null;
    const pendingTest = new Promise<HostReply>((resolve) => {
      resolveTest = resolve;
    });
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "auth-test") return pendingTest;
      return { ok: true, result: {} };
    };
    await renderSetup();
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "sk-test");
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    const sheet = document.querySelector("[data-provider-sheet='api-key']");
    expect(sheet?.getAttribute("aria-busy")).toBe("true");
    const busyButton = document.querySelector<HTMLButtonElement>(
      "[data-action='provider-test-save']",
    );
    expect(busyButton?.textContent).toContain("Testing...");
    expect(busyButton?.getAttribute("aria-busy")).toBe("true");
    expect(sheet?.querySelector("[data-spinner]")).not.toBeNull();
    await act(async () => {
      resolveTest?.({
        ok: true,
        result: { ok: false, status_code: 401, message: "The API key was rejected.", hint: "", models: [] },
      });
      await pendingTest;
    });
    await flush();
    expect(
      document.querySelector("[data-provider-sheet='api-key']")?.getAttribute("aria-busy"),
    ).toBeNull();
    expect(
      document
        .querySelector("[data-action='provider-test-save']")
        ?.getAttribute("aria-busy"),
    ).toBeNull();
  });

  test("shows a spinner on the fetch models button while the gateway answers", async () => {
    let resolveModels: ((reply: HostReply) => void) | null = null;
    const pendingModels = new Promise<HostReply>((resolve) => {
      resolveModels = resolve;
    });
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "gateway-models-fetch") return pendingModels;
      return { ok: true, result: {} };
    };
    await renderSetup();
    await click(document.querySelector("[data-setup-method='gateway']"));
    await flush();
    await setValue(
      document.querySelector<HTMLInputElement>("input[name='gatewayEndpoint']"),
      "http://localhost:4000/v1",
    );
    await setValue(
      document.querySelector<HTMLInputElement>("input[name='providerApiKey']"),
      "gw-key",
    );
    const fetchButton = () =>
      document.querySelector<HTMLButtonElement>(
        "[data-action='gateway-fetch-models']",
      );
    await click(fetchButton());
    expect(fetchButton()?.textContent).toContain("Fetching...");
    expect(fetchButton()?.getAttribute("aria-busy")).toBe("true");
    expect(fetchButton()?.querySelector("[data-spinner]")).not.toBeNull();
    await act(async () => {
      resolveModels?.({
        ok: true,
        result: {
          ok: true,
          status_code: 200,
          message: "OK",
          hint: "Found 1 model.",
          models: ["gpt-a"],
        },
      });
      await pendingModels;
    });
    await flush();
    expect(fetchButton()?.getAttribute("aria-busy")).toBeNull();
    expect(document.querySelector("select[name='gatewayModel']")).not.toBeNull();
  });

  test("a rejected key shows the plain-English message and hint", async () => {
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "auth-test") {
        return {
          ok: true,
          result: {
            ok: false,
            status_code: 401,
            message: "The API key was rejected.",
            hint: "Check that the key is active and has access to this API.",
            models: [],
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "bad-key");
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    await flush();
    const feedback = document.querySelector("[data-provider-feedback='error']");
    expect(feedback?.textContent).toContain("The API key was rejected.");
    expect(feedback?.textContent).toContain("Check that the key is active");
    expect(calls.some((call) => call.command === "auth-save")).toBe(false);
    expect(connected).toEqual([]);
  });

  test("a custom gateway fetches models, keeps the profile name, and saves", async () => {
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "gateway-models-fetch") {
        return { ok: true, result: { ok: true, status_code: 200, message: "OK", hint: "Found 2 models.", models: ["gpt-a", "gpt-b"] } };
      }
      if (command === "auth-test") {
        return { ok: true, result: { ok: true, status_code: 200, message: "OK", hint: "", models: [] } };
      }
      if (command === "auth-save") {
        return {
          ok: true,
          result: {
            provider: args.provider,
            profile: String(args.profile ?? "default"),
            mode: "api",
            source: "third-party",
            storage: "keychain",
            activated: true,
            description: "Gateway",
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='gateway']"));
    await flush();
    await setValue(document.querySelector<HTMLInputElement>("input[name='gatewayProfile']"), "litellm");
    await setValue(document.querySelector<HTMLInputElement>("input[name='gatewayEndpoint']"), "http://localhost:4000/v1");
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "gw-key");
    await click(document.querySelector("[data-action='gateway-fetch-models']"));
    await flush();
    const select = document.querySelector<HTMLSelectElement>("select[name='gatewayModel']");
    expect(select).not.toBeNull();
    expect(Array.from(select!.options).map((option) => option.value)).toEqual(["", "gpt-a", "gpt-b"]);
    await setValue(select, "gpt-b");
    await submitForm(document.querySelector("[data-provider-sheet='gateway']"));
    await flush();
    const saveCall = calls.find((call) => call.command === "auth-save");
    expect(saveCall?.args).toMatchObject({
      provider: "claude",
      source: "third-party",
      profile: "litellm",
      endpoint: "http://localhost:4000/v1",
      key: "gw-key",
      model: "gpt-b",
    });
    expect(connected).toEqual(["claude"]);
  });

  test("backing out of a subscription sheet ignores a late install plan", async () => {
    let resolvePlan: ((reply: HostReply) => void) | null = null;
    const pendingPlan = new Promise<HostReply>((resolve) => {
      resolvePlan = resolve;
    });
    const plan = {
      provider: "claude",
      name: "Claude Code",
      package_name: "@anthropic-ai/claude-code",
      description: "Claude Code is installed.",
      os: "macos",
      arch: "arm64",
      supported: true,
      unsupported_reason: null,
      installed: true,
      path: "/usr/local/bin/claude",
      version: "1.0.0",
      binary: "claude",
      install_dir: "/usr/local/bin",
      source_url: "https://example.test",
      prerequisites: [],
      missing_prerequisites: [],
      steps: [],
    };
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") return pendingPlan;
      return { ok: true, result: {} };
    };
    await renderSetup();
    await click(document.querySelector("[data-setup-method='subscription']"));
    await flush();
    const checking = document.querySelector(".provider-setup__note.loading-line");
    expect(checking?.querySelector("[data-spinner]")).not.toBeNull();
    expect(checking?.textContent).toContain("Checking installation...");
    await click(document.querySelector("[data-action='provider-setup-back']"));
    expect(document.querySelector("[data-provider-sheet]")).toBeNull();
    expect(document.querySelector(".provider-setup__methods")).not.toBeNull();
    await act(async () => {
      resolvePlan?.({ ok: true, result: plan });
      await pendingPlan;
    });
    await flush();
    expect(document.querySelector("[data-provider-sheet]")).toBeNull();
    expect(document.querySelector(".provider-setup__methods")).not.toBeNull();
    expect(document.querySelector(".provider-setup__note.loading-line")).toBeNull();
  });

  test("a missing subscription harness installs and continues straight into sign-in", async () => {
    let installed = false;
    let loginStatus = 0;
    const installPlan = () => ({
      provider: "claude",
      name: "Claude Code",
      package_name: "@anthropic-ai/claude-code",
      description: installed
        ? "Claude Code is installed."
        : "Claude Code is not installed yet.",
      os: "macos",
      arch: "arm64",
      supported: true,
      unsupported_reason: null,
      installed,
      path: installed ? "/usr/local/bin/claude" : null,
      version: installed ? "1.0.0" : null,
      binary: "claude",
      install_dir: "/usr/local/bin",
      source_url: "https://example.test",
      prerequisites: [],
      missing_prerequisites: [],
      steps: [],
    });
    const installJob = (state: "running" | "succeeded") => ({
      job_id: "install-1",
      kind: "install",
      provider: "claude",
      profile: null,
      state,
      oauth_url: null,
      device_code: null,
      message: `Installing Claude Code: ${state}`,
      hint: null,
      exit_code: state === "succeeded" ? 0 : null,
      lines: [],
      steps: [],
      step_index: 0,
      installed: state === "succeeded" ? true : null,
      path: null,
      version: null,
      started_at: 0,
      finished_at: state === "succeeded" ? 1 : null,
    });
    const loginJob = (state: "running" | "succeeded") => ({
      job_id: "login-1",
      kind: "login",
      provider: "claude",
      profile: "default",
      state,
      oauth_url: "https://login.example.test/authorize",
      device_code: "ABCD-1234",
      message: null,
      hint: null,
      exit_code: state === "succeeded" ? 0 : null,
      lines: [],
      steps: [],
      step_index: 0,
      installed: null,
      path: null,
      version: null,
      started_at: 0,
      finished_at: state === "succeeded" ? 1 : null,
    });
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") return { ok: true, result: installPlan() };
      if (command === "harness-install") {
        return { ok: true, result: installJob("running") };
      }
      if (command === "harness-install-status") {
        installed = true;
        return { ok: true, result: installJob("succeeded") };
      }
      if (command === "auth-login") {
        if (!installed) return { ok: false, error: "sign-in started before the install finished" };
        return { ok: true, result: loginJob("running") };
      }
      if (command === "auth-login-status") {
        loginStatus += 1;
        return {
          ok: true,
          result: loginJob(loginStatus >= 2 ? "succeeded" : "running"),
        };
      }
      return { ok: true, result: {} };
    };
    const opened: string[] = [];
    dom.window.open = ((url: string) => {
      opened.push(url);
      return null;
    }) as typeof dom.window.open;
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='subscription']"));
    await waitFor(() => document.querySelector("[data-install-plan='missing']"));
    expect(document.querySelector("[data-action='harness-install-start']")).not.toBeNull();
    expect(document.querySelector("[data-action='auth-login-start']")).toBeNull();
    await click(document.querySelector("[data-action='harness-install-start']"));
    const installing = await waitFor(() =>
      document.querySelector("[data-auth-job='install']"),
    );
    const installButton = document.querySelector<HTMLButtonElement>(
      "[data-action='harness-install-start']",
    );
    expect(installButton?.disabled).toBe(true);
    expect(installButton?.getAttribute("aria-busy")).toBe("true");
    expect(installButton?.textContent).toContain("Installing...");
    expect(installButton?.querySelector("[data-spinner]")).not.toBeNull();
    expect(installing.getAttribute("data-auth-job")).toBe("install");
    await click(document.querySelector("[data-action='harness-install-start']"));
    await flush();
    expect(calls.filter((call) => call.command === "harness-install")).toHaveLength(1);
    // The install finishing starts sign-in on its own: no second click.
    const code = await waitFor(() => document.querySelector("[data-device-code]"));
    expect(code.textContent).toBe("ABCD-1234");
    expect(opened).toEqual(["https://login.example.test/authorize"]);
    expect(document.querySelector("[data-auth-job='login']")).not.toBeNull();
    const signInButton = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-start']",
    );
    expect(signInButton?.disabled).toBe(true);
    expect(signInButton?.getAttribute("aria-busy")).toBe("true");
    expect(signInButton?.textContent).toContain("Signing in...");
    await click(signInButton);
    await flush();
    expect(calls.filter((call) => call.command === "auth-login")).toHaveLength(1);
    await waitFor(() =>
      document.querySelector("[data-provider-feedback='ok']")?.textContent?.includes(
        "Signed in.",
      ),
    );
    expect(connected).toEqual(["claude"]);
    expect(calls.filter((call) => call.command === "auth-login")).toHaveLength(1);
    expect(document.querySelector("[data-auth-job]")).toBeNull();
  });

  test("a failed subscription install does not start sign-in and settles idle", async () => {
    let installed = false;
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") {
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "@anthropic-ai/claude-code",
            description: "Claude Code is not installed yet.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed,
            path: null,
            version: null,
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "harness-install") {
        return {
          ok: true,
          result: {
            job_id: "install-1",
            kind: "install",
            provider: "claude",
            profile: null,
            state: "running",
            oauth_url: null,
            device_code: null,
            message: "Installing Claude Code...",
            hint: null,
            exit_code: null,
            lines: [],
            steps: [],
            step_index: 0,
            installed: null,
            path: null,
            version: null,
            started_at: 0,
            finished_at: null,
          },
        };
      }
      if (command === "harness-install-status") {
        return {
          ok: true,
          result: {
            job_id: "install-1",
            kind: "install",
            provider: "claude",
            profile: null,
            state: "failed",
            oauth_url: null,
            device_code: null,
            message: "The install did not finish.",
            hint: "Check your network and try again.",
            exit_code: 1,
            lines: [],
            steps: [],
            step_index: 0,
            installed: false,
            path: null,
            version: null,
            started_at: 0,
            finished_at: 1,
          },
        };
      }
      return { ok: true, result: {} };
    };
    await renderSetup();
    await click(document.querySelector("[data-setup-method='subscription']"));
    await waitFor(() => document.querySelector("[data-install-plan='missing']"));
    await click(document.querySelector("[data-action='harness-install-start']"));
    const failure = await waitFor(() =>
      document.querySelector("[data-provider-feedback='error']"),
    );
    expect(failure.textContent).toContain("The install did not finish.");
    expect(failure.textContent).toContain("Check your network and try again.");
    expect(calls.filter((call) => call.command === "auth-login")).toHaveLength(0);
    expect(document.querySelector("[data-auth-job]")).toBeNull();
    const installButton = document.querySelector<HTMLButtonElement>(
      "[data-action='harness-install-start']",
    );
    expect(installButton?.disabled).toBe(false);
    expect(installButton?.getAttribute("aria-busy")).toBeNull();
  });

  test("a poll error settles the job panel instead of leaving it spinning", async () => {
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") {
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "@anthropic-ai/claude-code",
            description: "Claude Code is installed.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed: true,
            path: "/usr/local/bin/claude",
            version: "1.0.0",
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "auth-login") {
        return {
          ok: true,
          result: {
            job_id: "login-1",
            kind: "login",
            provider: "claude",
            profile: "default",
            state: "running",
            oauth_url: null,
            device_code: "ABCD-1234",
            message: null,
            hint: null,
            exit_code: null,
            lines: [],
            steps: [],
            step_index: 0,
            installed: null,
            path: null,
            version: null,
            started_at: 0,
            finished_at: null,
          },
        };
      }
      if (command === "auth-login-status") {
        return { ok: false, error: "host error" };
      }
      return { ok: true, result: {} };
    };
    await renderSetup();
    await click(document.querySelector("[data-setup-method='subscription']"));
    await flush();
    await flush();
    await click(document.querySelector("[data-action='auth-login-start']"));
    await waitFor(() => document.querySelector("[data-device-code]"));
    const failure = await waitFor(() =>
      document.querySelector("[data-provider-feedback='error']"),
    );
    expect(failure.textContent).toContain("host error");
    expect(document.querySelector("[data-auth-job]")).toBeNull();
    expect(document.querySelector("[data-device-code]")).toBeNull();
    const signInButton = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-start']",
    );
    expect(signInButton?.disabled).toBe(false);
    expect(signInButton?.getAttribute("aria-busy")).toBeNull();
  });

  test("cancel waits for the job id, stops the poll at once, and settles on the host reply", async () => {
    let resolveStart: ((reply: HostReply) => void) | null = null;
    const pendingStart = new Promise<HostReply>((resolve) => {
      resolveStart = resolve;
    });
    let resolveStatus: ((reply: HostReply) => void) | null = null;
    const pendingStatus = new Promise<HostReply>((resolve) => {
      resolveStatus = resolve;
    });
    let resolveCancel: ((reply: HostReply) => void) | null = null;
    const pendingCancel = new Promise<HostReply>((resolve) => {
      resolveCancel = resolve;
    });
    const loginJob = (state: "running" | "succeeded") => ({
      job_id: "login-1",
      kind: "login",
      provider: "claude",
      profile: "default",
      state,
      oauth_url: "https://login.example.test/authorize",
      device_code: "ABCD-1234",
      message: null,
      hint: null,
      exit_code: state === "succeeded" ? 0 : null,
      lines: [],
      steps: [],
      step_index: 0,
      installed: null,
      path: null,
      version: null,
      started_at: 0,
      finished_at: state === "succeeded" ? 1 : null,
    });
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") {
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "@anthropic-ai/claude-code",
            description: "Claude Code is installed.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed: true,
            path: "/usr/local/bin/claude",
            version: "1.0.0",
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "auth-login") return pendingStart;
      if (command === "auth-login-status") return pendingStatus;
      if (command === "auth-login-cancel") {
        if (args.job_id !== "login-1") {
          return { ok: false, error: `cancel sent for the wrong job: ${String(args.job_id)}` };
        }
        return pendingCancel;
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='subscription']"));
    await waitFor(() => document.querySelector("[data-install-plan='installed']"));
    await click(document.querySelector("[data-action='auth-login-start']"));
    await waitFor(() => document.querySelector("[data-auth-job='login']"));
    // Before the start reply names the host job there is nothing to cancel.
    const cancelBeforeId = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-cancel']",
    );
    expect(cancelBeforeId?.disabled).toBe(true);
    expect(cancelBeforeId?.getAttribute("aria-busy")).toBeNull();
    await act(async () => {
      resolveStart?.({ ok: true, result: loginJob("running") });
      await pendingStart;
    });
    await waitFor(() => document.querySelector("[data-device-code]"));
    const cancelReady = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-cancel']",
    );
    expect(cancelReady?.disabled).toBe(false);
    await waitFor(() =>
      calls.some((call) => call.command === "auth-login-status") ? true : null,
    );
    await click(cancelReady);
    expect(
      calls.find((call) => call.command === "auth-login-cancel")?.args,
    ).toEqual({ job_id: "login-1" });
    const cancelling = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-cancel']",
    );
    expect(cancelling?.disabled).toBe(true);
    expect(cancelling?.textContent).toContain("Cancelling...");
    expect(cancelling?.querySelector("[data-spinner]")).not.toBeNull();
    expect(cancelling?.getAttribute("aria-busy")).toBe("true");
    // The status poll that was in flight lands while the host cancel runs: it
    // must not finish sign-in.
    await act(async () => {
      resolveStatus?.({ ok: true, result: loginJob("succeeded") });
      await pendingStatus;
    });
    await flush();
    const statusCalls = () =>
      calls.filter((call) => call.command === "auth-login-status").length;
    expect(statusCalls()).toBe(1);
    // Wait past one poll interval: the loop stopped, so no status call lands.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 800));
    });
    expect(statusCalls()).toBe(1);
    expect(connected).toEqual([]);
    expect(document.querySelector("[data-provider-feedback='ok']")).toBeNull();
    expect(document.querySelector("[data-auth-job='login']")).not.toBeNull();
    await act(async () => {
      resolveCancel?.({ ok: true, result: loginJob("running") });
      await pendingCancel;
    });
    await flush();
    expect(document.querySelector("[data-auth-job]")).toBeNull();
    expect(document.querySelector("[data-device-code]")).toBeNull();
    expect(connected).toEqual([]);
    const signIn = document.querySelector<HTMLButtonElement>(
      "[data-action='auth-login-start']",
    );
    expect(signIn?.disabled).toBe(false);
    expect(signIn?.getAttribute("aria-busy")).toBeNull();
  });

  test("an API key save installs a missing harness before connecting", async () => {
    let installed = false;
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "auth-test") {
        return {
          ok: true,
          result: { ok: true, status_code: 200, message: "OK", hint: "", models: [] },
        };
      }
      if (command === "auth-save") {
        return {
          ok: true,
          result: {
            provider: args.provider,
            profile: "default",
            mode: "api",
            source: "direct",
            storage: "env-file",
            activated: true,
            description: "API key",
          },
        };
      }
      if (command === "harness-install-plan") {
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "@anthropic-ai/claude-code",
            description: "Claude Code is not installed yet.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed,
            path: installed ? "/usr/local/bin/claude" : null,
            version: installed ? "1.0.0" : null,
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "harness-install") {
        return {
          ok: true,
          result: {
            job_id: "install-2",
            kind: "install",
            provider: "claude",
            profile: null,
            state: "running",
            oauth_url: null,
            device_code: null,
            message: "Installing Claude Code...",
            hint: null,
            exit_code: null,
            lines: [],
            steps: [],
            step_index: 0,
            installed: null,
            path: null,
            version: null,
            started_at: 0,
            finished_at: null,
          },
        };
      }
      if (command === "harness-install-status") {
        installed = true;
        return {
          ok: true,
          result: {
            job_id: "install-2",
            kind: "install",
            provider: "claude",
            profile: null,
            state: "succeeded",
            oauth_url: null,
            device_code: null,
            message: "Installed Claude Code.",
            hint: null,
            exit_code: 0,
            lines: [],
            steps: [],
            step_index: 0,
            installed: true,
            path: "/usr/local/bin/claude",
            version: "1.0.0",
            started_at: 0,
            finished_at: 1,
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    await waitFor(() => document.querySelector("[data-install-plan='missing']"));
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "sk-test");
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    await waitFor(() =>
      document.querySelector("[data-provider-feedback='ok']")?.textContent?.includes(
        "Saved. Install Claude Code to finish.",
      ),
    );
    expect(connected).toEqual([]);
    const install = document.querySelector<HTMLButtonElement>(
      "[data-action='harness-install-start']",
    );
    expect(install?.className).toBe("provider-setup__primary");
    expect(install?.textContent).toBe("Install Claude Code");
    await click(install);
    await waitFor(() => connected.length === 1);
    expect(connected).toEqual(["claude"]);
  });

  test("a save rechecks a missing harness before connecting", async () => {
    let planCalls = 0;
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") {
        planCalls += 1;
        if (planCalls === 1) return { ok: true, result: {} };
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "Claude Code",
            description: "Claude Code is not installed yet.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed: false,
            path: null,
            version: null,
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "auth-test") {
        return {
          ok: true,
          result: { ok: true, status_code: 200, message: "OK", hint: "", models: [] },
        };
      }
      if (command === "auth-save") {
        return {
          ok: true,
          result: {
            provider: args.provider,
            profile: "default",
            mode: "api",
            source: "direct",
            storage: "env-file",
            activated: true,
            description: "API key",
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    await setValue(
      document.querySelector<HTMLInputElement>("input[name='providerApiKey']"),
      "sk-test",
    );
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    await waitFor(() =>
      document.querySelector("[data-provider-feedback='ok']")?.textContent?.includes(
        "Saved. Install Claude Code to finish.",
      ),
    );
    expect(planCalls).toBe(2);
    expect(connected).toEqual([]);
    const install = document.querySelector<HTMLButtonElement>(
      "[data-action='harness-install-start']",
    );
    expect(install?.className).toBe("provider-setup__primary");
    expect(install?.textContent).toBe("Install Claude Code");
  });

  test("subscription sign-in shows the device code and completes after polling", async () => {
    let statusCalls = 0;
    handler = (command) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "harness-install-plan") {
        return {
          ok: true,
          result: {
            provider: "claude",
            name: "Claude Code",
            package_name: "@anthropic-ai/claude-code",
            description: "Claude Code is installed.",
            os: "macos",
            arch: "arm64",
            supported: true,
            unsupported_reason: null,
            installed: true,
            path: "/usr/local/bin/claude",
            version: "1.0.0",
            binary: "claude",
            install_dir: "/usr/local/bin",
            source_url: "https://example.test",
            prerequisites: [],
            missing_prerequisites: [],
            steps: [],
          },
        };
      }
      if (command === "auth-login") {
        return {
          ok: true,
          result: {
            job_id: "job-1",
            kind: "login",
            provider: "claude",
            profile: "default",
            state: "running",
            oauth_url: "https://login.example.test/authorize",
            device_code: "ABCD-1234",
            message: null,
            hint: null,
            exit_code: null,
            lines: [],
            steps: [],
            step_index: 0,
            installed: null,
            path: null,
            version: null,
            started_at: 0,
            finished_at: null,
          },
        };
      }
      if (command === "auth-login-status") {
        statusCalls += 1;
        return {
          ok: true,
          result: {
            job_id: "job-1",
            kind: "login",
            provider: "claude",
            profile: "default",
            state: statusCalls >= 2 ? "succeeded" : "running",
            oauth_url: "https://login.example.test/authorize",
            device_code: "ABCD-1234",
            message: null,
            hint: null,
            exit_code: statusCalls >= 2 ? 0 : null,
            lines: [],
            steps: [],
            step_index: 0,
            installed: null,
            path: null,
            version: null,
            started_at: 0,
            finished_at: statusCalls >= 2 ? 1 : null,
          },
        };
      }
      return { ok: true, result: {} };
    };
    const opened: string[] = [];
    dom.window.open = ((url: string) => {
      opened.push(url);
      return null;
    }) as typeof dom.window.open;
    const connected: string[] = [];
    await renderSetup({ onConnected: (provider) => void connected.push(provider) });
    await click(document.querySelector("[data-setup-method='subscription']"));
    await flush();
    await flush();
    await click(document.querySelector("[data-action='auth-login-start']"));
    const code = await waitFor(() => document.querySelector("[data-device-code]"));
    expect(opened).toEqual(["https://login.example.test/authorize"]);
    expect(code.textContent).toBe("ABCD-1234");
    await waitFor(() => document.querySelector("[data-provider-feedback='ok']"));
    expect(connected).toEqual(["claude"]);
    expect(document.querySelector("[data-provider-feedback='ok']")?.textContent).toContain("Signed in.");
  });

  test("a ready onboarding harness shows the Get started checklist, demo, and tour", async () => {
    const ready = harness({
      auth: { ...harness().auth, api_key_present: true },
    });
    const started: string[] = [];
    await renderSetup({
      harnesses: [ready],
      projectName: "AECON",
      onStartChatting: () => started.push("start"),
      onDemo: () => started.push("demo"),
      onTour: () => started.push("tour"),
    });
    expect(document.querySelector("[data-provider-setup='ready']")).not.toBeNull();
    expect(document.querySelector("#provider-setup-heading")?.textContent).toBe("Get started");
    expect(document.querySelector("[data-setup-step='project']")?.getAttribute("data-state")).toBe("done");
    expect(document.querySelector("[data-setup-step='project']")?.textContent).toContain("AECON");
    expect(document.querySelector("[data-setup-step='connect']")?.getAttribute("data-state")).toBe("done");
    expect(document.querySelector("[data-setup-step='connect']")?.textContent).toContain("Claude Code");
    await click(document.querySelector("[data-action='start-chatting']"));
    await click(document.querySelector("[data-action='run-orchestration-demo']"));
    await click(document.querySelector("[data-action='start-tour']"));
    expect(started).toEqual(["start", "demo", "tour"]);
    await click(document.querySelector("[data-action='add-provider']"));
    await flush();
    expect(document.querySelector("[data-provider-setup='choose']")).not.toBeNull();
    expect(document.querySelectorAll("[data-setup-method]").length).toBe(7);
  });

  test("a ready harness in Settings shows the calm connected state", async () => {
    const ready = harness({
      auth: { ...harness().auth, api_key_present: true },
    });
    await renderSetup({ harnesses: [ready] });
    expect(document.querySelector("[data-provider-setup='ready']")).not.toBeNull();
    expect(document.querySelector("#provider-setup-heading")?.textContent).toBe("Connected");
    expect(document.querySelector("[data-setup-step]")).toBeNull();
    expect(document.querySelector("[data-action='start-chatting']")).toBeNull();
    expect(document.querySelector("[data-action='run-orchestration-demo']")).toBeNull();
    expect(document.querySelector("[data-action='start-tour']")).toBeNull();
    await click(document.querySelector("[data-action='add-provider']"));
    await flush();
    expect(document.querySelector("[data-provider-setup='choose']")).not.toBeNull();
    expect(document.querySelectorAll("[data-setup-method]").length).toBe(7);
  });

  test("connecting in onboarding shows the checklist instead of closing the sheet", async () => {
    handler = (command, args) => {
      if (command === "auth-options") return { ok: true, result: AUTH_OPTIONS };
      if (command === "auth-test") {
        return { ok: true, result: { ok: true, status_code: 200, message: "OK", hint: "", models: [] } };
      }
      if (command === "auth-save") {
        return {
          ok: true,
          result: {
            provider: args.provider,
            profile: "default",
            mode: "api",
            source: "direct",
            storage: "env-file",
            activated: true,
            description: "API key",
          },
        };
      }
      return { ok: true, result: {} };
    };
    const connected: string[] = [];
    function Host() {
      const [ready, setReady] = useState(false);
      const item = harness({
        auth: { ...harness().auth, api_key_present: ready },
      });
      return createElement(ProviderSetup, {
        harnesses: [item],
        profiles: null,
        projectName: "AECON",
        onConnected: (provider) => {
          connected.push(provider);
          setReady(true);
        },
        onStartChatting: () => undefined,
        onDismiss: () => undefined,
      });
    }
    await act(async () => {
      root!.render(createElement(Host));
    });
    await flush();
    await click(document.querySelector("[data-setup-method='api-key']"));
    await flush();
    await setValue(document.querySelector<HTMLInputElement>("input[name='providerApiKey']"), "sk-test");
    await submitForm(document.querySelector("[data-provider-sheet='api-key']"));
    const checklist = await waitFor(() => document.querySelector("[data-setup-step='project']"));
    expect(checklist.textContent).toContain("AECON");
    expect(connected).toEqual(["claude"]);
  });
});
