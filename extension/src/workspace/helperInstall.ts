/// Helper install screen model. Detects this computer's OS and architecture
/// from browser client hints, picks the release installer asset, and bounds
/// the background auto-poll while the screen waits for the helper.

export const HELPER_RELEASES_URL =
  "https://github.com/billy-enrizky/baton/releases/latest";
export const HELPER_DOWNLOAD_BASE = `${HELPER_RELEASES_URL}/download`;

/// The release workflow publishes the CLI archives and SHA256SUMS only until
/// it also uploads the helper installers. Until then the setup screen links
/// to the releases page rather than a direct asset URL that would 404.
export const HELPER_INSTALLERS_PUBLISHED = false;

export type HelperOs = "macos" | "windows" | "linux" | "unknown";
export type HelperArch = "arm64" | "x64" | "unknown";

export type HelperPlatform = {
  os: HelperOs;
  arch: HelperArch;
  label: string;
  asset: string | null;
  downloadUrl: string;
};

export type HelperPlatformInput = {
  userAgent: string;
  platform?: string;
  architecture?: string | null;
};

function helperArch(value: string | null | undefined): HelperArch {
  const lower = (value ?? "").trim().toLowerCase();
  if (!lower) return "unknown";
  if (lower === "arm" || lower === "arm64" || lower === "aarch64") return "arm64";
  if (
    lower === "x86" ||
    lower === "x64" ||
    lower === "x86_64" ||
    lower === "amd64"
  ) {
    return "x64";
  }
  return "unknown";
}

function platformResult(
  os: HelperOs,
  arch: HelperArch,
  label: string,
  asset: string | null,
): HelperPlatform {
  return {
    os,
    arch,
    label,
    asset,
    downloadUrl:
      asset && HELPER_INSTALLERS_PUBLISHED
        ? `${HELPER_DOWNLOAD_BASE}/${asset}`
        : HELPER_RELEASES_URL,
  };
}

/// Chrome reports `MacIntel` for both Intel and Apple Silicon Macs, and the
/// user agent carries no CPU architecture, so the client-hint architecture is
/// the only arm64 signal. Without it the download falls back to the releases
/// page instead of guessing the wrong installer.
export function helperPlatform(input: HelperPlatformInput): HelperPlatform {
  const ua = input.userAgent ?? "";
  const plat = input.platform ?? "";
  const hint = helperArch(input.architecture);

  if (/Macintosh|Mac OS X/i.test(ua) || /^Mac/i.test(plat)) {
    const label =
      hint === "arm64" ? "macOS Apple Silicon" : hint === "x64" ? "macOS Intel" : "macOS";
    const asset =
      hint === "arm64"
        ? "Baton-macOS-arm64.pkg"
        : hint === "x64"
          ? "Baton-macOS-x64.pkg"
          : null;
    return platformResult("macos", hint, label, asset);
  }
  if (/Windows/i.test(ua) || /^Win/i.test(plat)) {
    const uaArch: HelperArch = /ARM64|aarch64/i.test(ua)
      ? "arm64"
      : /Win64|x64|WOW64/i.test(ua)
        ? "x64"
        : "unknown";
    const arch = hint !== "unknown" ? hint : uaArch;
    if (arch === "arm64") {
      return platformResult("windows", "arm64", "Windows on ARM", null);
    }
    const asset = arch === "x64" ? "Baton-Windows-x64.msi" : null;
    return platformResult("windows", arch, "Windows x64", asset);
  }
  if (/Linux/i.test(ua) || /Linux/i.test(plat)) {
    const uaArch: HelperArch = /aarch64|arm64/i.test(ua)
      ? "arm64"
      : /x86_64|x86-64|amd64/i.test(ua)
        ? "x64"
        : "unknown";
    const arch = hint !== "unknown" ? hint : uaArch;
    const label = arch === "arm64" ? "Linux arm64" : arch === "x64" ? "Linux x64" : "Linux";
    const asset =
      arch === "arm64"
        ? "Baton-Linux-arm64.deb"
        : arch === "x64"
          ? "Baton-Linux-x64.deb"
          : null;
    return platformResult("linux", arch, label, asset);
  }
  return platformResult("unknown", "unknown", "this computer", null);
}

/// Backoff for the auto-poll while the setup screen is visible: quick at
/// first, then steady at ten seconds so a waiting tab stays quiet.
export const HELPER_POLL_DELAYS_MS: readonly number[] = [1000, 2000, 4000, 8000, 10000];

export function helperPollDelay(attempt: number): number {
  const count = Number.isFinite(attempt) ? attempt : 0;
  const index = Math.max(
    0,
    Math.min(Math.floor(count), HELPER_POLL_DELAYS_MS.length - 1),
  );
  return HELPER_POLL_DELAYS_MS[index] ?? 10000;
}
