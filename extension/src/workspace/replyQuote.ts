/// Orca's reply quote: a plain-text quote of the message a send answers, written
/// for the agent at the top of the message and read back by the user's bubble.

export const REPLY_OWN_HEAD = "> Replying to my earlier message:";
export const REPLY_EXCERPT_MAX = 500;

const AGENT_HEAD = /^> Replying to the earlier message from (.+):$/;
const FENCE_OPEN = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const FENCE_CLOSE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const LIST_ITEM = /^([ \t]*)(?:[-*+]|\d{1,9}[.)])([ \t]+)/;
const PROSE_MARKER = /^\s{0,3}(#{1,6}\s+|>\s?|[-*+]\s+)/;

export type ReplyAuthor = "user" | "agent";

export type ReplyTarget = {
  /// Unique per Reply pick, so a send consumes only the target it captured.
  id: string;
  /// The message the reply answers; empty when rebuilt from a sent quote.
  messageId: string;
  author: ReplyAuthor;
  /// The original speaker's name for an agent message.
  label: string | null;
  /// What the strip shows and the quote carries.
  excerpt: string;
};

export type ReplyQuote = {
  author: ReplyAuthor;
  label: string | null;
  excerpt: string;
  /// The user's words exactly as typed, after the quote block.
  rest: string;
};

/// Reads a sent reply back so the user's own bubble can show the quote compactly.
export function replyQuoteOf(text: string): ReplyQuote | null {
  // Most messages are not replies; skip the split on every row render.
  if (!text.startsWith("> Replying to ")) return null;
  const lines = text.split(/\r?\n/);
  const first = lines[0] ?? "";
  const agentHead = AGENT_HEAD.exec(first);
  if (!agentHead && first !== REPLY_OWN_HEAD) return null;
  let end = 1;
  while (end < lines.length && (lines[end] ?? "").startsWith(">")) end += 1;
  // A reply always carries a quote line (a bare ">" for an empty one); a
  // heading alone is just text.
  if (end === 1) return null;
  const excerpt = lines
    .slice(1, end)
    .map((line) => line.replace(/^>\s?/, ""))
    .join("\n")
    // Keeps a first code line's indentation.
    .replace(/^(?:[^\S\n]*\n)+/, "")
    .trimEnd();
  // The words exactly as sent, line endings included, after the one blank line
  // the format adds.
  let offset = 0;
  for (let line = 0; line < end; line += 1) {
    const next = text.indexOf("\n", offset);
    offset = next === -1 ? text.length : next + 1;
  }
  return {
    author: agentHead ? "agent" : "user",
    label: agentHead?.[1] ?? null,
    excerpt,
    rest: text.slice(offset).replace(/^\r?\n/, ""),
  };
}

function columns(space: string, from = 0): number {
  let column = from;
  for (const char of space) {
    column = char === "\t" ? column + 4 - (column % 4) : column + 1;
  }
  return column - from;
}

function leadingColumns(line: string): number {
  return columns(/^[ \t]*/.exec(line)?.[0] ?? "");
}

function listContentColumn(line: string): number | null {
  const match = LIST_ITEM.exec(line);
  if (!match) return null;
  const indent = match[1] ?? "";
  const spacing = match[2] ?? "";
  const markerWidth =
    columns(indent) + (match[0].length - indent.length - spacing.length);
  const padding = columns(spacing, markerWidth);
  return markerWidth + (padding >= 1 && padding <= 4 ? padding : 1);
}

type ExcerptLine = { text: string; code: boolean; fence: boolean };

/// Every line with the fenced code block it opens, continues or closes. A block
/// opened inside a list item ends with the item, at the first non-blank line
/// indented less than its text.
function excerptLines(text: string): ExcerptLine[] {
  const lines = text.split(/\r?\n/);
  const out: ExcerptLine[] = [];
  let fence: { marker: string; length: number; container: number | null } | null = null;
  let itemColumn: number | null = null;
  for (const line of lines) {
    const blank = line.trim() === "";
    if (!fence && !blank) {
      if (itemColumn !== null && leadingColumns(line) < itemColumn) itemColumn = null;
      const item = listContentColumn(line);
      if (item !== null) itemColumn = item;
    }
    if (fence) {
      const close = FENCE_CLOSE.exec(line)?.[1] ?? "";
      if (close && close[0] === fence.marker && close.length >= fence.length) {
        out.push({ text: line, code: false, fence: true });
        fence = null;
        continue;
      }
      if (fence.container !== null && !blank && leadingColumns(line) < fence.container) {
        fence = null;
        itemColumn = null;
      } else {
        out.push({ text: line, code: true, fence: false });
        continue;
      }
    }
    const open = FENCE_OPEN.exec(line);
    if (open?.[1] && !(open[1][0] === "`" && (open[2] ?? "").includes("`"))) {
      const container =
        itemColumn !== null && leadingColumns(line) >= itemColumn ? itemColumn : null;
      fence = { marker: open[1][0] ?? "`", length: open[1].length, container };
      out.push({ text: line, code: false, fence: true });
      continue;
    }
    out.push({ text: line, code: false, fence: false });
  }
  return out;
}

/// The message's own words: an earlier reply's quote, fence delimiters and prose
/// markers are left out.
function replyOwnWords(text: string): string {
  const own = replyQuoteOf(text)?.rest ?? text;
  const lines: string[] = [];
  for (const entry of excerptLines(own.replaceAll("\r\n", "\n"))) {
    if (entry.fence) continue;
    const words = entry.code ? entry.text : entry.text.replace(PROSE_MARKER, "");
    if (lines.length > 0) {
      lines.push(words);
    } else if (words.trim()) {
      lines.push(entry.code ? words : words.trimStart());
    }
  }
  return lines.join("\n").trimEnd();
}

/// The message's own words up to the cap, counted in characters; a cut one ends
/// in "…" within it.
export function replyExcerpt(text: string): string {
  const trimmed = replyOwnWords(text);
  const characters = Array.from(trimmed);
  if (characters.length <= REPLY_EXCERPT_MAX) return trimmed;
  return `${characters.slice(0, REPLY_EXCERPT_MAX - 1).join("").trimEnd()}…`;
}

/// The text a reply sends: a quote of the message it answers, written for the
/// agent, then the user's words.
export function withReplyQuote(
  text: string,
  target: Pick<ReplyTarget, "author" | "excerpt"> & { label?: string | null },
  agentLabel: string,
): string {
  const quoted = target.excerpt
    .split(/\r?\n/)
    .map((line) => (line.trim() ? `> ${line}` : ">"))
    .join("\n");
  const name = target.label?.trim() || agentLabel.trim() || "Agent";
  const head =
    target.author === "agent"
      ? `> Replying to the earlier message from ${name}:`
      : REPLY_OWN_HEAD;
  const body = text.trim();
  return body ? `${head}\n${quoted}\n\n${text}` : `${head}\n${quoted}`;
}

/// The first non-empty line of a quote, shown beside the user's words.
export function replyFirstLine(excerpt: string): string {
  return excerpt.split(/\r?\n/).find((line) => line.trim()) ?? "";
}

/// Whether the excerpt needs more than its one-line summary.
export function replyHasMoreLines(excerpt: string): boolean {
  return excerpt.split(/\r?\n/).filter((line) => line.trim()).length > 1;
}

/// "Replying to …" above the composer while a reply is picked.
export function replyStripLabel(target: Pick<ReplyTarget, "author" | "label">): string {
  return target.author === "agent"
    ? `Replying to ${target.label?.trim() || "Agent"}`
    : "Replying to your message";
}

/// "Replied to …" beside the user's words once the reply is sent.
export function replyChipLabel(quote: Pick<ReplyQuote, "author" | "label">): string {
  return quote.author === "agent"
    ? `Replied to ${quote.label?.trim() || "Agent"}`
    : "Replied to your message";
}

/// A reply target one send claimed. The claim is a monotonic id unique to
/// that send, so a late success can clear the strip only while it still owns
/// the newest claim: a newer send that quoted the same strip keeps it.
export type ReplyClaim = {
  scope: string;
  id: string;
  claim: number;
};

export type ReplyClaimState = {
  /// The newest claim for each reply scope.
  owners: Record<string, number>;
  /// The newest claim id issued.
  seq: number;
};

export const INITIAL_REPLY_CLAIMS: ReplyClaimState = { owners: {}, seq: 0 };

/// Claims the displayed reply target for one send. A second send on the same
/// target claims it again under a new id, so the older send's success no
/// longer owns the strip.
export function beginReplyClaim(
  state: ReplyClaimState,
  scope: string,
  target: Pick<ReplyTarget, "id"> | null,
): { state: ReplyClaimState; reply: ReplyClaim | null } {
  if (!target) return { state, reply: null };
  const claim = state.seq + 1;
  return {
    state: { owners: { ...state.owners, [scope]: claim }, seq: claim },
    reply: { scope, id: target.id, claim },
  };
}

/// Releases a claim on a successful send. Only the newest claim for the scope
/// still owns the strip; an older claim clears nothing.
export function releaseReplyClaim(
  state: ReplyClaimState,
  reply: ReplyClaim,
): { state: ReplyClaimState; owned: boolean } {
  if (state.owners[reply.scope] !== reply.claim) {
    return { state, owned: false };
  }
  const owners = { ...state.owners };
  delete owners[reply.scope];
  return { state: { ...state, owners }, owned: true };
}

/// Drops a scope's claim when its strip is cancelled or replaced, so a send
/// that quoted the old strip can no longer release it.
export function forgetReplyClaim(
  state: ReplyClaimState,
  scope: string,
): ReplyClaimState {
  if (!(scope in state.owners)) return state;
  const owners = { ...state.owners };
  delete owners[scope];
  return { ...state, owners };
}
