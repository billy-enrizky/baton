import type { Message } from "./catalog";

/// Formats a turn duration the way Orca's turn bar does: whole seconds,
/// `12s`, `1m 5s`, `1h 2m 5s`.
export function formatTurnDuration(totalSeconds: number) {
  const seconds = Number.isFinite(totalSeconds)
    ? Math.max(0, Math.floor(totalSeconds))
    : 0;
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${minutes % 60}m ${seconds % 60}s`;
}

/// The live turn bar's elapsed value (`Working for 7s`) from the host's open
/// turn start stamp. A missing or unreadable stamp returns null so the bar
/// falls back to plain `Working` instead of guessing.
export function workingForLabel(
  startedAt: string | null | undefined,
  nowMs: number,
) {
  if (!startedAt) return null;
  const started = Date.parse(startedAt);
  if (!Number.isFinite(started) || !Number.isFinite(nowMs)) return null;
  return formatTurnDuration(Math.max(0, nowMs - started) / 1000);
}

/// The settled `Worked for 1s` value for the first assistant row of a turn,
/// measured from that turn's message timestamps. Sub-half-second turns and
/// later assistant rows of the same turn have no label.
export function workedForTurn(messages: Message[], message: Message) {
  if (message.role !== "assistant") return null;
  const sameTurn = messages.filter(
    (entry) => entry.turn === message.turn && entry.id <= message.id,
  );
  if (sameTurn[0]?.role === "assistant" && sameTurn[0]?.id !== message.id) return null;
  const firstAssistant = sameTurn.find((entry) => entry.role === "assistant");
  if (firstAssistant?.id !== message.id) return null;
  const times = messages
    .filter((entry) => entry.turn === message.turn)
    .map((entry) => Date.parse(entry.created_at))
    .filter(Number.isFinite);
  if (times.length < 2) return null;
  const elapsed = Math.max(...times) - Math.min(...times);
  if (elapsed < 500) return null;
  return formatTurnDuration(Math.max(1, Math.round(elapsed / 1000)));
}
