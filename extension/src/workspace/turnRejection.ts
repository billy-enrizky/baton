import type { TurnRejection } from "./catalog";

/// The host's newest turn refusal when it is newer than the last one this view
/// handled. A missing, malformed, or already-seen record returns null so the
/// poll keeps waiting for the accepted turn instead of guessing.
export function freshTurnRejection(
  rejection: TurnRejection | null | undefined,
  seenSeq: number,
): TurnRejection | null {
  if (!rejection) return null;
  const seq = Number(rejection.seq);
  if (!Number.isFinite(seq) || seq <= 0 || seq <= seenSeq) return null;
  const reason =
    typeof rejection.reason === "string" ? rejection.reason.trim() : "";
  if (!reason) return null;
  return { seq, reason, retry: rejection.retry === true };
}

/// The alert for a refused turn. The host's own reason is kept so the user can
/// act on it, and the restored prompt is named only when it went back.
export function turnRejectionNotice(
  rejection: TurnRejection,
  restored: boolean,
): string {
  const reason = rejection.reason.trim() || "the host refused the turn";
  if (restored) return `Turn not started: ${reason}. The message is back in the prompt.`;
  return `Turn not started: ${reason}`;
}
