import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";

function idFromHex(hex: string) {
  return hex
    .slice(0, 32)
    .replace(/[0-9a-f]/g, (char) => String.fromCharCode(97 + Number.parseInt(char, 16)));
}

/// Chrome derives the extension id from the manifest `key` when present and
/// from the unpacked directory path otherwise.
export function extensionIdForDir(dir: string): string {
  let key: unknown;
  try {
    key = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8")).key;
  } catch {
    key = undefined;
  }
  if (typeof key === "string" && key.replace(/\s+/g, "")) {
    const der = Buffer.from(key.replace(/\s+/g, ""), "base64");
    return idFromHex(createHash("sha256").update(der).digest("hex"));
  }
  return idFromHex(createHash("sha256").update(dir).digest("hex"));
}
