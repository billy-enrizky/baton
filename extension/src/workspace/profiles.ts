import type { HarnessProfile } from "./catalog";

export function profileOptionLabel(profile: HarnessProfile): string {
  const codexSuffix = profile.codex_profile
    ? ` (codex: ${profile.codex_profile})`
    : "";
  const statusSuffix =
    profile.status === "ready"
      ? ""
      : ` (${profile.status === "signed_out" ? "signed out" : "cooling"})`;
  return `${profile.name}${codexSuffix}${statusSuffix}`;
}

export function profileSwitchMessage(
  provider: string,
  profileName: string,
  codexProfile: string | null | undefined,
): string {
  const codexSuffix = codexProfile ? ` (codex: ${codexProfile})` : "";
  return `${provider} account set to ${profileName}${codexSuffix}`;
}
