import type { Harness, ProviderProfiles } from "./catalog";

export type HarnessAuthNotice = {
  kind: "missing-api-key" | "endpoint-missing" | "signed-out";
  message: string;
  action: "api-key" | "accounts";
  actionLabel: string;
};

/// What the host already knows about whether the selected harness can run a
/// turn: API mode needs a present key and a ready recipe; subscription mode
/// banners only when the active profile is marked signed out. An unknown
/// state returns null, so the banner never guesses.
export function harnessAuthNotice(
  harness: Harness | undefined,
  providerProfiles: ProviderProfiles | undefined,
): HarnessAuthNotice | null {
  if (!harness) return null;
  const active = providerProfiles?.profiles.find((profile) => profile.active);
  if (active?.status === "signed_out") {
    return {
      kind: "signed-out",
      message: `${harness.name} isn't signed in.`,
      action: "accounts",
      actionLabel: "Open accounts",
    };
  }
  if (harness.auth.mode === "api") {
    if (!harness.auth.api_key_present) {
      return {
        kind: "missing-api-key",
        message: `${harness.name} needs an API key before a turn can run.`,
        action: "api-key",
        actionLabel: "Set API key",
      };
    }
    if (!harness.auth.api_recipe_ready) {
      return {
        kind: "endpoint-missing",
        message: `${harness.name} has an API key but its endpoint is missing.`,
        action: "api-key",
        actionLabel: "Fix API key settings",
      };
    }
  }
  return null;
}
