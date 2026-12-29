import type { Harness } from "./catalog";

export type TransportHealthEvent =
  | { ok: true }
  | { ok: false; detail: string };

const TRANSPORT_ERROR_PATTERNS = [
  "native host timed out",
  "native host ping timed out",
  "native host disconnected",
  "native host unavailable",
  "native host has exited",
  "native messaging host",
  "specified native messaging host not found",
  "bridge error",
  "could not establish connection",
  "receiving end does not exist",
  "extension context invalidated",
  "message port closed",
];

/// Identifies transport-level bridge errors where the local Baton host or
/// native messaging pipe is unreachable, distinct from host-returned command
/// errors (such as `not_found`, `git_error`, or `not_permitted`).
export function isTransportError(detail: string): boolean {
  const lower = detail.trim().toLowerCase();
  if (!lower) return false;
  return TRANSPORT_ERROR_PATTERNS.some((pattern) => lower.includes(pattern));
}

/// Status-bar sentence for an unreachable helper. Transport wording stays in
/// the collapsed Technical details; the visible copy says what happened.
export function transportDetailMessage(detail: string): string {
  return isTransportError(detail) ? "Baton Helper is not responding." : detail;
}

/// Immediately picks a non-stale preview model when switching harnesses so the
/// composer never displays the previous harness's model while the new catalog
/// is loading.
export function harnessPreviewModel(
  harness: Pick<Harness, "model">,
  remembered?: { model?: string | null } | null,
): string {
  const saved = (remembered?.model ?? "").trim();
  if (saved) return saved;
  return (harness.model ?? "").trim();
}
