/// Drafts are keyed by the thread they belong to, except the New thread
/// composer's own rows: "new" and the parked "unsent:<n>" rows can each be
/// opened in the New thread composer. The composer edits one slot at a time,
/// so opening a row adopts its key and every edit, Send, and restore writes
/// to that key instead of the thread on screen.

export const NEW_THREAD_DRAFT_KEY = "new";
const PARKED_DRAFT_PREFIX = "unsent:";

/// True for a parked New thread draft row: a New thread send that never
/// created its thread when its slot already held a newer draft.
export function isUnsentDraftKey(key: string): boolean {
  return key.startsWith(PARKED_DRAFT_PREFIX);
}

/// True for a draft key the New thread composer owns rather than one thread.
export function isNewThreadDraftKey(key: string): boolean {
  return key === NEW_THREAD_DRAFT_KEY || isUnsentDraftKey(key);
}

/// Puts a failed send's text back in its draft slot. A slot that already
/// holds the exact same text is the same draft (a New thread create failed
/// before its slot was cleared), so it is left alone. A slot that holds newer
/// text keeps it: a thread draft wins, while a New thread slot parks the
/// failed text in its own unsent row so neither text is lost.
export function restoreDraftSlot(
  current: Record<string, string>,
  draftKey: string,
  text: string,
): Record<string, string> {
  const existing = current[draftKey] ?? "";
  if (existing === text) return current;
  if (existing.trim() !== "") {
    if (!isNewThreadDraftKey(draftKey)) return current;
    let index = 1;
    while ((current[`${PARKED_DRAFT_PREFIX}${index}`] ?? "").trim() !== "") index += 1;
    return { ...current, [`${PARKED_DRAFT_PREFIX}${index}`]: text };
  }
  return { ...current, [draftKey]: text };
}
