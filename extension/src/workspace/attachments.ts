import type { Harness } from "./catalog";

export type AttachmentKind = "image" | "file";

export type PendingAttachment = {
  path: string;
  name: string;
  kind: AttachmentKind;
  bytes?: number;
};

const IMAGE_HARNESSES = new Set([
  "codex",
  "claude",
  "grok",
  "cursor",
  "opencode",
  "antigravity",
]);
const FILE_HARNESSES = new Set(["codex", "claude", "opencode"]);

/// Mirrors the host's single-harness attachment rules: configured agents take
/// images, and only Codex, Claude, and OpenCode take file attachments.
export function attachmentSupport(
  harness: Pick<Harness, "id" | "kind"> | undefined,
  kind: AttachmentKind,
) {
  if (!harness) return false;
  if (harness.kind === "configured") return kind === "image";
  return kind === "image" ? IMAGE_HARNESSES.has(harness.id) : FILE_HARNESSES.has(harness.id);
}

export function attachmentSupportMessage(kind: AttachmentKind) {
  return kind === "image"
    ? "Image attachments are supported on a Codex, Claude, Grok, Cursor, OpenCode, Antigravity, or configured agent thread."
    : "File attachments are supported on a Codex, Claude, or OpenCode thread.";
}

export function attachmentKindForName(name: string): AttachmentKind {
  return /\.(png|jpe?g|gif|webp)$/i.test(name) ? "image" : "file";
}

export function attachmentMarker(attachment: Pick<PendingAttachment, "path" | "kind">) {
  return attachment.kind === "image"
    ? `[image: ${attachment.path}]`
    : `[file: ${attachment.path}]`;
}

/// Appends one full-line marker per attachment, the form the adapters parse.
export function withAttachmentMarkers(text: string, attachments: PendingAttachment[]) {
  if (attachments.length === 0) return text;
  const body = text.trimEnd();
  const markers = attachments.map(attachmentMarker).join("\n");
  return body ? `${body}\n${markers}` : markers;
}

const MARKER_PATTERN = /^\[(image|file):\s*(.+)\]$/;

/// Splits stored prompt text into prose and the attachment markers the
/// composer appended, so the transcript can render chips instead of paths.
export function splitAttachmentMarkers(text: string): {
  text: string;
  attachments: PendingAttachment[];
} {
  const kept: string[] = [];
  const attachments: PendingAttachment[] = [];
  for (const line of text.split("\n")) {
    const match = MARKER_PATTERN.exec(line.trim());
    if (!match) {
      kept.push(line);
      continue;
    }
    const path = (match[2] ?? "").trim();
    if (!path) {
      kept.push(line);
      continue;
    }
    const kind: AttachmentKind = match[1] === "image" ? "image" : "file";
    const base = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
    const name = base.replace(/^upload-[0-9a-f]{32}-/, "");
    attachments.push({ path, name, kind });
  }
  return { text: kept.join("\n").trimEnd(), attachments };
}

export async function readFileBase64(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}
