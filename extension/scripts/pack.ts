// Packs the built extension into baton-extension.zip and applies the Chrome
// Web Store public key to the unpacked build.
//
// The Web Store rejects a manifest that carries a `key` field, so the zip is
// staged without one. After the first draft upload, paste the Item ID and the
// Package tab public key into cws.json: `bun run pack` then writes `key` into
// dist/manifest.json so the unpacked build gets the same ID as the Web Store
// item, while the upload zip stays key-free.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export function extensionIdFromHex(hex: string): string {
  return hex
    .slice(0, 32)
    .replace(/[0-9a-f]/g, (char) => String.fromCharCode(97 + Number.parseInt(char, 16)));
}

export function deriveExtensionId(publicKeyBase64: string | null | undefined): string {
  const key = (publicKeyBase64 ?? "").replace(/\s+/g, "");
  const der = Buffer.from(key, "base64");
  if (der.length < 16) throw new Error("cws.json publicKey is not a base64 public key");
  return extensionIdFromHex(createHash("sha256").update(der).digest("hex"));
}

export function deriveUnpackedExtensionId(distDir: string): string {
  const path = realpathSync(distDir);
  return extensionIdFromHex(createHash("sha256").update(path).digest("hex"));
}

export function readCwsConfig(extensionRoot: string): { extensionId: string; publicKey: string } {
  const file = join(extensionRoot, "cws.json");
  if (!existsSync(file)) return { extensionId: "", publicKey: "" };
  const raw = JSON.parse(readFileSync(file, "utf8"));
  return {
    extensionId: typeof raw.extensionId === "string" ? raw.extensionId.trim() : "",
    publicKey: typeof raw.publicKey === "string" ? raw.publicKey.replace(/\s+/g, "") : "",
  };
}

export function packExtension(extensionRoot: string): {
  zipPath: string;
  unpackedId: string;
  uploadId: string;
} {
  const dist = join(extensionRoot, "dist");
  const manifestPath = join(dist, "manifest.json");
  if (!existsSync(manifestPath)) {
    throw new Error("dist/manifest.json is missing; run bun run build first");
  }
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const cws = readCwsConfig(extensionRoot);

  if (cws.publicKey) {
    const derived = deriveExtensionId(cws.publicKey);
    if (cws.extensionId && cws.extensionId !== derived) {
      throw new Error(
        `cws.json extensionId ${cws.extensionId} does not match the public key id ${derived}`,
      );
    }
    writeFileSync(manifestPath, JSON.stringify({ ...manifest, key: cws.publicKey }, null, 2) + "\n");
  } else if (manifest.key) {
    delete manifest.key;
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + "\n");
  }

  const zipPath = join(extensionRoot, "baton-extension.zip");
  rmSync(zipPath, { force: true });
  const stage = mkdtempSync(join(tmpdir(), "baton-extension-pack-"));
  try {
    cpSync(dist, stage, { recursive: true });
    const uploadManifest = JSON.parse(readFileSync(join(stage, "manifest.json"), "utf8"));
    delete uploadManifest.key;
    writeFileSync(
      join(stage, "manifest.json"),
      JSON.stringify(uploadManifest, null, 2) + "\n",
    );
    execFileSync("zip", ["-r", zipPath, "."], { cwd: stage, stdio: "ignore" });
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
  return {
    zipPath,
    unpackedId: cws.publicKey ? deriveExtensionId(cws.publicKey) : deriveUnpackedExtensionId(dist),
    uploadId: cws.extensionId || (cws.publicKey ? deriveExtensionId(cws.publicKey) : ""),
  };
}

if (import.meta.main) {
  const root = join(import.meta.dirname, "..");
  const result = packExtension(root);
  console.log(`packed ${result.zipPath}`);
  console.log(`unpacked extension id: ${result.unpackedId}`);
}
