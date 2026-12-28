import { describe, expect, test } from "bun:test";
import { createHash, generateKeyPairSync } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  deriveExtensionId,
  packExtension,
  readCwsConfig,
} from "../scripts/pack";

const unpackedManifest = {
  manifest_version: 3,
  name: "Baton",
  version: "0.1.0",
  background: { service_worker: "service-worker.js", type: "module" },
  permissions: ["nativeMessaging"],
};

function tempExtension() {
  const root = mkdtempSync(join(tmpdir(), "baton-cws-pack-"));
  const dist = join(root, "dist");
  mkdirSync(dist, { recursive: true });
  writeFileSync(join(dist, "manifest.json"), JSON.stringify(unpackedManifest, null, 2));
  writeFileSync(join(dist, "workspace.html"), "<!doctype html><html></html>");
  writeFileSync(join(dist, "service-worker.js"), "// worker\n");
  return root;
}

function publicKeyBase64() {
  const { publicKey } = generateKeyPairSync("rsa", {
    modulusLength: 1024,
    publicKeyEncoding: { type: "spki", format: "der" },
    privateKeyEncoding: { type: "pkcs8", format: "pem" },
  });
  return Buffer.from(publicKey).toString("base64");
}

describe.skipIf(process.platform === "win32")("chrome web store pack", () => {
  test("derives the extension id from a public key like Chrome does", () => {
    const key = publicKeyBase64();
    const id = deriveExtensionId(key);
    expect(id).toMatch(/^[a-p]{32}$/);
    expect(deriveExtensionId(key.replace(/(.{20})/, "$1\n"))).toBe(id);
    const der = Buffer.from(key, "base64");
    const hex = createHash("sha256").update(der).digest("hex").slice(0, 32);
    const expected = [...hex]
      .map((char) => String.fromCharCode(97 + Number.parseInt(char, 16)))
      .join("");
    expect(id).toBe(expected);
  });

  test("puts the public key in dist and strips it from the upload zip", () => {
    const root = tempExtension();
    try {
      const key = publicKeyBase64();
      const id = deriveExtensionId(key);
      writeFileSync(
        join(root, "cws.json"),
        JSON.stringify({ extensionId: id, publicKey: key }),
      );
      const result = packExtension(root);
      expect(result.unpackedId).toBe(id);
      expect(result.uploadId).toBe(id);
      expect(existsSync(result.zipPath)).toBe(true);

      const distManifest = JSON.parse(readFileSync(join(root, "dist", "manifest.json"), "utf8"));
      expect(distManifest.key).toBe(key);

      const zipManifest = JSON.parse(
        Bun.spawnSync(["unzip", "-p", result.zipPath, "manifest.json"]).stdout.toString(),
      );
      expect(zipManifest.key).toBeUndefined();
      expect(zipManifest.manifest_version).toBe(3);

      const listing = Bun.spawnSync(["unzip", "-l", result.zipPath]).stdout.toString();
      expect(listing).toContain("workspace.html");
      expect(listing).toContain("service-worker.js");
      expect(listing).toContain("manifest.json");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("refuses a cws.json whose id does not match its public key", () => {
    const root = tempExtension();
    try {
      writeFileSync(
        join(root, "cws.json"),
        JSON.stringify({ extensionId: "a".repeat(32), publicKey: publicKeyBase64() }),
      );
      expect(() => packExtension(root)).toThrow(/does not match the public key id/);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("strips a stale key from dist when cws.json has no public key", () => {
    const root = tempExtension();
    try {
      const manifestPath = join(root, "dist", "manifest.json");
      writeFileSync(
        manifestPath,
        JSON.stringify({ ...unpackedManifest, key: publicKeyBase64() }, null, 2),
      );
      const result = packExtension(root);
      expect(result.unpackedId).toMatch(/^[a-p]{32}$/);
      const distManifest = JSON.parse(readFileSync(manifestPath, "utf8"));
      expect(distManifest.key).toBeUndefined();
      const zipManifest = JSON.parse(
        Bun.spawnSync(["unzip", "-p", result.zipPath, "manifest.json"]).stdout.toString(),
      );
      expect(zipManifest.key).toBeUndefined();
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("reads an empty config when cws.json is missing", () => {
    const root = tempExtension();
    try {
      expect(readCwsConfig(root)).toEqual({ extensionId: "", publicKey: "" });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
