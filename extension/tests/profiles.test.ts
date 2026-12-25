import { describe, expect, test } from "bun:test";
import type { HarnessProfile } from "../src/workspace/catalog";
import { profileOptionLabel, profileSwitchMessage } from "../src/workspace/profiles";

const base: HarnessProfile = {
  name: "work",
  active: false,
  status: "ready",
  cooldown_until: null,
  mode: "api",
  description: "api (PROFILE_KEY)",
  model: "gpt-6.4",
  codex_profile: null,
  api_key_present: true,
};

describe("profile labels", () => {
  test("appends the codex profile and status", () => {
    expect(
      profileOptionLabel({
        ...base,
        codex_profile: "litellm-ergo",
        status: "signed_out",
      }),
    ).toBe("work (codex: litellm-ergo) (signed out)");
    expect(profileOptionLabel({ ...base, status: "cooling" })).toBe(
      "work (cooling)",
    );
    expect(profileOptionLabel(base)).toBe("work");
  });

  test("names the codex profile in the switch message", () => {
    expect(profileSwitchMessage("codex", "work", "litellm-ergo")).toBe(
      "codex account set to work (codex: litellm-ergo)",
    );
    expect(profileSwitchMessage("codex", "work", null)).toBe(
      "codex account set to work",
    );
    expect(profileSwitchMessage("codex", "default", undefined)).toBe(
      "codex account set to default",
    );
  });
});
