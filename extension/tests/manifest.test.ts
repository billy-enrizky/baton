import { describe, expect, test } from "bun:test";
import manifestJson from "../public/manifest.json";

const manifest = manifestJson as chrome.runtime.ManifestV3;

describe("extension manifest", () => {
  test("is an MV3 action that opens a workspace with native messaging and session storage", () => {
    expect(manifest.manifest_version).toBe(3);
    expect(manifest.action?.default_popup).toBeUndefined();
    expect(manifest.permissions ?? []).toEqual([
      "nativeMessaging",
      "storage",
      "tabs",
      "scripting",
      "notifications",
    ]);
    expect(manifest.optional_host_permissions ?? []).toEqual(["http://*/*", "https://*/*"]);
    expect(manifest.optional_permissions ?? []).toEqual(["sessions", "tabGroups"]);
    expect(manifest.host_permissions ?? []).toEqual([]);
    expect(manifest.background?.service_worker).toBe("service-worker.js");
    expect(manifest.icons).toEqual({
      "16": "icons/icon-16.png",
      "32": "icons/icon-32.png",
      "48": "icons/icon-48.png",
      "128": "icons/icon-128.png",
    });
    expect(manifest.action?.default_icon).toEqual(manifest.icons);
  });
});
