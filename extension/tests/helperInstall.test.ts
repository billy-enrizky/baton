import { describe, expect, test } from "bun:test";
import {
  HELPER_DOWNLOAD_BASE,
  HELPER_INSTALLERS_PUBLISHED,
  HELPER_POLL_DELAYS_MS,
  HELPER_RELEASES_URL,
  helperPlatform,
  helperPollDelay,
} from "../src/workspace/helperInstall";

const macUserAgent =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/161.0.0.0 Safari/537.36";
const windowsUserAgent =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/161.0.0.0 Safari/537.36";
const linuxUserAgent =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/161.0.0.0 Safari/537.36";

/// Direct asset links are only valid after release.yml uploads the installers.
function releasesOrAsset(asset: string): string {
  return HELPER_INSTALLERS_PUBLISHED
    ? `${HELPER_DOWNLOAD_BASE}/${asset}`
    : HELPER_RELEASES_URL;
}

describe("helper install model", () => {
  test("the helper installer stays hidden until release assets are published", () => {
    const published = helperPlatform({
      userAgent: macUserAgent,
      platform: "MacIntel",
      architecture: "arm",
      installersPublished: true,
    });
    expect(published.installerAvailable).toBe(true);
    expect(published.downloadUrl).toBe(`${HELPER_DOWNLOAD_BASE}/Baton-macOS-arm64.pkg`);

    const unpublished = helperPlatform({
      userAgent: macUserAgent,
      platform: "MacIntel",
      architecture: "arm",
      installersPublished: false,
    });
    expect(unpublished.installerAvailable).toBe(false);
    expect(unpublished.downloadUrl).toBe(HELPER_RELEASES_URL);

    const unknown = helperPlatform({
      userAgent: macUserAgent,
      platform: "MacIntel",
      installersPublished: true,
    });
    expect(unknown.installerAvailable).toBe(false);
    expect(unknown.downloadUrl).toBe(HELPER_RELEASES_URL);
  });

  test("detects macOS Apple Silicon and Intel from the client-hint architecture", () => {
    const arm = helperPlatform({
      userAgent: macUserAgent,
      platform: "MacIntel",
      architecture: "arm",
    });
    expect(arm.os).toBe("macos");
    expect(arm.arch).toBe("arm64");
    expect(arm.label).toBe("macOS Apple Silicon");
    expect(arm.asset).toBe("Baton-macOS-arm64.pkg");
    expect(arm.installerAvailable).toBe(HELPER_INSTALLERS_PUBLISHED);
    expect(arm.downloadUrl).toBe(releasesOrAsset(arm.asset!));

    const intel = helperPlatform({
      userAgent: macUserAgent,
      platform: "MacIntel",
      architecture: "x86",
    });
    expect(intel.label).toBe("macOS Intel");
    expect(intel.asset).toBe("Baton-macOS-x64.pkg");
    expect(intel.downloadUrl).toBe(releasesOrAsset(intel.asset!));
  });

  test("falls back to the releases page when the macOS architecture is unknown", () => {
    const mac = helperPlatform({ userAgent: macUserAgent, platform: "MacIntel" });
    expect(mac.label).toBe("macOS");
    expect(mac.asset).toBeNull();
    expect(mac.downloadUrl).toBe(HELPER_RELEASES_URL);
  });

  test("detects Windows x64 from the user agent", () => {
    const windows = helperPlatform({ userAgent: windowsUserAgent, platform: "Win32" });
    expect(windows.os).toBe("windows");
    expect(windows.arch).toBe("x64");
    expect(windows.label).toBe("Windows x64");
    expect(windows.asset).toBe("Baton-Windows-x64.msi");
    expect(windows.downloadUrl).toBe(releasesOrAsset(windows.asset!));
  });

  test("does not offer an unpublished Windows on ARM installer", () => {
    const windows = helperPlatform({
      userAgent: windowsUserAgent,
      platform: "Win32",
      architecture: "arm",
    });
    expect(windows.label).toBe("Windows on ARM");
    expect(windows.asset).toBeNull();
    expect(windows.downloadUrl).toBe(HELPER_RELEASES_URL);
  });

  test("detects Linux x64 and arm64 from the user agent", () => {
    const x64 = helperPlatform({ userAgent: linuxUserAgent, platform: "Linux x86_64" });
    expect(x64.label).toBe("Linux x64");
    expect(x64.asset).toBe("Baton-Linux-x64.deb");

    const arm = helperPlatform({
      userAgent: "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 Chrome/161.0.0.0",
      platform: "Linux aarch64",
    });
    expect(arm.label).toBe("Linux arm64");
    expect(arm.asset).toBe("Baton-Linux-arm64.deb");
    expect(arm.downloadUrl).toBe(releasesOrAsset(arm.asset!));
  });

  test("names an unknown platform without guessing an installer", () => {
    const unknown = helperPlatform({ userAgent: "SomeBrowser/1.0", platform: "" });
    expect(unknown.os).toBe("unknown");
    expect(unknown.label).toBe("this computer");
    expect(unknown.asset).toBeNull();
    expect(unknown.downloadUrl).toBe(HELPER_RELEASES_URL);
  });

  test("bounds the auto-poll backoff", () => {
    expect(HELPER_POLL_DELAYS_MS).toEqual([1000, 2000, 4000, 8000, 10000]);
    expect(helperPollDelay(0)).toBe(1000);
    expect(helperPollDelay(1)).toBe(2000);
    expect(helperPollDelay(2)).toBe(4000);
    expect(helperPollDelay(3)).toBe(8000);
    expect(helperPollDelay(4)).toBe(10000);
    expect(helperPollDelay(99)).toBe(10000);
    expect(helperPollDelay(-1)).toBe(1000);
    expect(helperPollDelay(Number.NaN)).toBe(1000);
  });
});
