import { describe, expect, test } from "bun:test";
import type { Harness, ProviderProfiles } from "../src/workspace/catalog";
import { harnessAuthNotice } from "../src/workspace/auth";

function harness(auth: Partial<Harness["auth"]>): Harness {
  return {
    id: "claude",
    name: "Claude Code",
    kind: "builtin",
    binary: "claude",
    model: null,
    auth: {
      mode: "api",
      description: "api (ANTHROPIC_API_KEY)",
      api_key_present: true,
      api_recipe_ready: true,
      vendor_login: true,
      api_key: true,
      custom_base_url: true,
      ...auth,
    },
    effort: { supported: false, kind: "none", values: [] },
  };
}

function profiles(status: "ready" | "cooling" | "signed_out"): ProviderProfiles {
  return {
    id: "claude",
    name: "Claude Code",
    active: "default",
    profiles: [
      {
        name: "default",
        active: true,
        status,
        cooldown_until: null,
        mode: "subscription",
        description: "subscription (harness login)",
        model: "",
        api_key_present: false,
        codex_profile: null,
      },
    ],
  };
}

describe("harness auth notice", () => {
  test("banners a missing API key and a missing endpoint", () => {
    const missing = harnessAuthNotice(harness({ api_key_present: false }), undefined);
    expect(missing?.kind).toBe("missing-api-key");
    expect(missing?.action).toBe("api-key");
    expect(missing?.message).toContain("Claude Code needs an API key");
    const endpoint = harnessAuthNotice(
      harness({ api_key_present: true, api_recipe_ready: false }),
      undefined,
    );
    expect(endpoint?.kind).toBe("endpoint-missing");
    expect(endpoint?.actionLabel).toBe("Fix API key settings");
  });

  test("stays quiet for a ready API key or an unknown state", () => {
    expect(harnessAuthNotice(harness({}), undefined)).toBeNull();
    expect(harnessAuthNotice(undefined, profiles("signed_out"))).toBeNull();
  });

  test("banners a signed-out profile and links to accounts", () => {
    const subscription = harness({ mode: "subscription", api_key_present: false });
    const notice = harnessAuthNotice(subscription, profiles("signed_out"));
    expect(notice?.kind).toBe("signed-out");
    expect(notice?.action).toBe("accounts");
    expect(notice?.actionLabel).toBe("Open accounts");
    expect(notice?.message).toBe("Claude Code isn't signed in.");
    expect(harnessAuthNotice(subscription, profiles("ready"))).toBeNull();
    expect(harnessAuthNotice(subscription, profiles("cooling"))).toBeNull();
    expect(harnessAuthNotice(subscription, undefined)).toBeNull();
    const signedOutApi = harnessAuthNotice(harness({}), profiles("signed_out"));
    expect(signedOutApi?.kind).toBe("signed-out");
    expect(harnessAuthNotice(harness({}), profiles("ready"))).toBeNull();
  });
});
