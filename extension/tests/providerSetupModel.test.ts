import { describe, expect, test } from "bun:test";
import type { Harness, ProfileCatalog } from "../src/workspace/catalog";
import {
  buildSaveArgs,
  buildSetupDraft,
  defaultEndpoint,
  EMPTY_SETUP_DRAFT,
  harnessReady,
  isInstallPlan,
  jobTerminal,
  pickInitialHarness,
  prerequisiteNotice,
  providerLabel,
  readyHarness,
  setupMethod,
  type AuthOptions,
  type HarnessInstallPlan,
} from "../src/workspace/providerSetupModel";

function harness(overrides: Partial<Harness> = {}): Harness {
  return {
    id: "codex",
    name: "Codex",
    kind: "builtin",
    binary: "codex",
    profile: "default",
    model: null,
    auth: {
      mode: "api",
      description: "API key",
      api_key_present: true,
      api_recipe_ready: true,
      vendor_login: true,
      api_key: true,
      custom_base_url: false,
    },
    effort: { supported: true, kind: "level", values: ["low", "high"] },
    ...overrides,
  };
}

function profiles(status: "ready" | "signed_out" = "ready"): ProfileCatalog {
  return {
    providers: [
      {
        id: "codex",
        name: "Codex",
        active: "default",
        profiles: [
          {
            name: "default",
            active: true,
            status,
            cooldown_until: null,
            mode: "subscription",
            description: "Subscription",
            model: "",
            codex_profile: null,
            api_key_present: false,
          },
        ],
      },
    ],
  };
}

describe("harness readiness", () => {
  test("an API harness needs a key and a ready recipe", () => {
    expect(harnessReady(harness(), null)).toBe(true);
    expect(
      harnessReady(
        harness({ auth: { ...harness().auth, api_key_present: false } }),
        null,
      ),
    ).toBe(false);
    expect(
      harnessReady(
        harness({ auth: { ...harness().auth, api_recipe_ready: false } }),
        null,
      ),
    ).toBe(false);
  });

  test("a harness whose CLI is not installed is not ready", () => {
    expect(harnessReady(harness({ installed: false }), null)).toBe(false);
    expect(harnessReady(harness({ installed: true }), null)).toBe(true);
  });

  test("a signed-out subscription harness is not ready", () => {
    const subscription = harness({ auth: { ...harness().auth, mode: "subscription" } });
    expect(harnessReady(subscription, profiles("ready"))).toBe(true);
    expect(harnessReady(subscription, profiles("signed_out"))).toBe(false);
  });

  test("the first ready harness is returned", () => {
    const missing = harness({ id: "claude", auth: { ...harness().auth, api_key_present: false } });
    const ready = harness({ id: "codex" });
    expect(readyHarness([missing, ready], null)?.id).toBe("codex");
    expect(readyHarness([missing], null)).toBeNull();
  });

  test("a first run opens on a ready harness instead of the first entry", () => {
    const missing = harness({ id: "claude", auth: { ...harness().auth, api_key_present: false } });
    const ready = harness({ id: "codex" });
    expect(pickInitialHarness([missing, ready], null)?.id).toBe("codex");
    expect(pickInitialHarness([missing], null)?.id).toBe("claude");
  });

  test("a stored thread keeps its provider even when that harness is not ready", () => {
    const missing = harness({ id: "claude", auth: { ...harness().auth, api_key_present: false } });
    const ready = harness({ id: "codex" });
    expect(pickInitialHarness([missing, ready], null, "claude")?.id).toBe("claude");
    expect(pickInitialHarness([missing, ready], null, "gone")?.id).toBe("codex");
  });
});

describe("install plan guard", () => {
  test("accepts the complete host plan and rejects an empty reply", () => {
    const plan: HarnessInstallPlan = {
      provider: "claude",
      name: "Claude Code",
      package_name: "@anthropic-ai/claude-code",
      description: "Claude Code is not installed.",
      os: "macos",
      arch: "arm64",
      supported: true,
      unsupported_reason: null,
      installed: false,
      path: null,
      version: null,
      binary: "claude",
      install_dir: "/Users/example/.local/bin",
      source_url: "https://example.test",
      prerequisites: [{ name: "node", present: true, required: true }],
      missing_prerequisites: [],
      steps: ["Install Claude Code"],
    };
    expect(isInstallPlan(plan)).toBe(true);
    expect(isInstallPlan({})).toBe(false);
    expect(isInstallPlan(null)).toBe(false);
    expect(isInstallPlan({ ...plan, name: undefined })).toBe(false);
  });
});

describe("setup draft builders", () => {
  const base = { ...EMPTY_SETUP_DRAFT, provider: "claude" };

  test("an API key carries only the key", () => {
    expect(buildSetupDraft("api-key", { ...base, key: " sk-test " })).toEqual({
      provider: "claude",
      source: "direct",
      key: "sk-test",
    });
  });

  test("Bedrock carries region and profile", () => {
    expect(
      buildSetupDraft("bedrock", { ...base, region: "us-east-1", awsProfile: "work" }),
    ).toEqual({ provider: "claude", source: "bedrock", region: "us-east-1", aws_profile: "work" });
  });

  test("Vertex carries project, region, and credentials file", () => {
    expect(
      buildSetupDraft("vertex", {
        ...base,
        provider: "antigravity",
        projectId: "my-project",
        region: "us-central1",
        credentialsFile: "~/adc.json",
      }),
    ).toEqual({
      provider: "antigravity",
      source: "vertex",
      project_id: "my-project",
      region: "us-central1",
      credentials_file: "~/adc.json",
    });
  });

  test("a custom gateway keeps the profile name and model on save", () => {
    const state = {
      ...base,
      provider: "codex",
      profile: "litellm",
      endpoint: "http://localhost:4000/v1",
      key: "gw-key",
      model: "gpt-4o",
    };
    expect(buildSetupDraft("gateway", state)).toEqual({
      provider: "codex",
      source: "third-party",
      endpoint: "http://localhost:4000/v1",
      key: "gw-key",
      model: "gpt-4o",
    });
    expect(buildSaveArgs("gateway", state)).toEqual({
      provider: "codex",
      source: "third-party",
      endpoint: "http://localhost:4000/v1",
      key: "gw-key",
      model: "gpt-4o",
      profile: "litellm",
      activate: true,
    });
    expect(buildSaveArgs("gateway", { ...state, profile: "default" }, false)).not.toHaveProperty(
      "profile",
    );
  });

  test("Vercel and Azure shape their own args", () => {
    expect(
      buildSetupDraft("vercel", { ...base, provider: "codex", endpoint: "https://x", key: "k" }),
    ).toEqual({ provider: "codex", source: "vercel", endpoint: "https://x", key: "k" });
    expect(
      buildSetupDraft("azure", { ...base, provider: "codex", endpoint: "https://a", key: "k", model: "m" }),
    ).toEqual({ provider: "codex", source: "azure", endpoint: "https://a", key: "k", model: "m" });
  });
});

describe("setup metadata", () => {
  test("methods list providers and labels", () => {
    expect(setupMethod("subscription")?.providers).toContain("antigravity");
    expect(setupMethod("azure")?.providers).toEqual(["codex"]);
    expect(setupMethod(null)).toBeNull();
    expect(providerLabel("claude")).toBe("Claude Code");
    expect(providerLabel("configured-x")).toBe("configured-x");
  });

  test("default endpoints read the host options", () => {
    const options: AuthOptions = {
      sources: [
        {
          id: "vercel",
          label: "Vercel AI Gateway",
          providers: ["claude", "codex"],
          fields: ["key", "endpoint"],
          default_endpoints: { claude: "https://ai-gateway.vercel.sh" },
        },
      ],
      aws_profiles: [],
      aws_default_region: null,
      gcp_project: null,
      gcp_adc_present: false,
      keychain_available: true,
      env_file_path: "~/secrets.env",
    };
    expect(defaultEndpoint(options, "vercel", "claude")).toBe("https://ai-gateway.vercel.sh");
    expect(defaultEndpoint(options, "vercel", "codex")).toBe("");
    expect(defaultEndpoint(null, "vercel", "claude")).toBe("");
  });

  test("prerequisite notices are plain English", () => {
    const plan = {
      provider: "codex",
      name: "Codex",
      package_name: "codex",
      description: "Install Codex",
      os: "macos",
      arch: "arm64",
      supported: true,
      unsupported_reason: null,
      installed: false,
      path: null,
      version: null,
      binary: "codex",
      install_dir: "/tmp",
      source_url: "https://example.test",
      prerequisites: [{ name: "curl", present: false, required: true }],
      missing_prerequisites: ["curl"],
      steps: [],
    } satisfies HarnessInstallPlan;
    expect(prerequisiteNotice(plan)).toBe("Install curl first, then try again.");
    expect(prerequisiteNotice({ ...plan, missing_prerequisites: [] })).toBeNull();
    expect(
      prerequisiteNotice({ ...plan, supported: false, unsupported_reason: "No Linux build" }),
    ).toBe("No Linux build");
    expect(jobTerminal(null)).toBe(false);
    expect(
      jobTerminal({
        job_id: "j",
        kind: "login",
        provider: "codex",
        profile: null,
        state: "succeeded",
        oauth_url: null,
        device_code: null,
        message: null,
        hint: null,
        exit_code: 0,
        lines: [],
        steps: [],
        step_index: 0,
        installed: null,
        path: null,
        version: null,
        started_at: 0,
        finished_at: 1,
      }),
    ).toBe(true);
  });
});
