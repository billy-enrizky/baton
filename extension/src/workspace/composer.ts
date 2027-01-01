export type ComposerCatalog = {
  models: string[];
  current: string;
  efforts: string[];
  modelEfforts?: Record<string, string[]>;
};

export type ComposerSelection = {
  models: string[];
  model: string;
  efforts: string[];
  effort: string;
};

export function composerSelectionKey(
  harnessId: string,
  profile?: string | null,
): string {
  const trimmed = (profile ?? "").trim();
  if (!trimmed || trimmed === "default") return harnessId;
  return `${harnessId}/${trimmed}`;
}

export function effortsForModel(
  model: string,
  defaultEfforts: string[],
  modelEfforts?: Record<string, string[]>,
): string[] {
  const specific = modelEfforts?.[model];
  if (specific && specific.length > 0) return [...specific];
  return [...defaultEfforts];
}

export function pickComposerValue(
  values: string[],
  candidate: string | null | undefined,
) {
  const value = (candidate ?? "").trim();
  if (value && values.includes(value)) return value;
  return values[0] ?? value;
}

const EFFORT_RANK: Readonly<Record<string, number>> = {
  none: 0,
  off: 0,
  minimal: 1,
  low: 2,
  medium: 3,
  high: 4,
  xhigh: 5,
  max: 6,
  ultra: 7,
};

function effortRank(value: string): number | undefined {
  return EFFORT_RANK[value.trim().toLowerCase()];
}

/// Orca's weak-to-strong effort order for the keyboard shortcut: `default`
/// leads, ranked levels sort by strength, and unranked levels keep their slot.
export function orderedComposerEfforts(efforts: string[]): string[] {
  const defaults = efforts.filter((value) => value.trim().toLowerCase() === "default");
  const levels = efforts.filter((value) => value.trim().toLowerCase() !== "default");
  const ranked = levels
    .filter((value) => effortRank(value) !== undefined)
    .sort((a, b) => (effortRank(a) ?? 0) - (effortRank(b) ?? 0));
  let next = 0;
  const ordered = levels.map((value) =>
    effortRank(value) === undefined ? value : ranked[next++]!,
  );
  return [...defaults, ...ordered];
}

export type ComposerEffortStep = {
  handled: boolean;
  next: string | null;
};

/// Shift+Up and Shift+Down step reasoning effort from the prompt box. An
/// unlisted current value returns `handled: false` so the prompt box keeps its
/// normal text selection keys.
export function stepComposerEffort(
  efforts: string[],
  current: string,
  direction: 1 | -1,
): ComposerEffortStep {
  const stops = orderedComposerEfforts(efforts);
  if (stops.length < 2) return { handled: false, next: null };
  const index = stops.indexOf(current);
  if (index === -1) return { handled: false, next: null };
  return { handled: true, next: stops[index + direction] ?? null };
}

/// Resolves the model and effort lists after a harness, profile, thread, or
/// catalog change. The configured current model stays selectable even when the
/// host catalog omits it, and a remembered or thread-stored choice wins when
/// it is still offered. Per-model effort levels narrow the effort picker when
/// the host reports them.
export function resolveComposerSelection(
  catalog: ComposerCatalog,
  preferred: { model?: string | null; effort?: string | null } = {},
): ComposerSelection {
  const current = (catalog.current ?? "").trim();
  const models =
    current && !catalog.models.includes(current)
      ? [current, ...catalog.models]
      : [...catalog.models];
  const remembered = (preferred.model ?? "").trim();
  const model = models.includes(remembered)
    ? remembered
    : models.includes(current)
      ? current
      : (models[0] ?? remembered);
  const efforts = effortsForModel(model, catalog.efforts, catalog.modelEfforts);
  return {
    models,
    model,
    efforts,
    effort: pickComposerValue(efforts, preferred.effort),
  };
}

/// Rows the prompt textarea shows. A clicked composer is a long rectangle even
/// when the draft is short; a compact composer follows its draft lines up to
/// the same height, so an Escape collapse never hides a line the user typed.
export function composerFieldRows(expanded: boolean, prompt: string): number {
  if (expanded) return 8;
  const lines = prompt.split("\n").length;
  return Math.min(8, Math.max(1, lines));
}

export function filterModelOptions(models: string[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return models;
  return models.filter((model) => model.toLowerCase().includes(needle));
}

export function composerTriggerLabel(input: {
  harness: string;
  profile?: string | null;
  model: string;
  effort: string;
}) {
  const profile = (input.profile ?? "").trim();
  return {
    harness: input.harness || "Harness",
    profile: profile && profile !== "default" ? profile : "",
    model: input.model || "Default model",
    effort:
      input.effort && input.effort !== "default" ? input.effort : "",
  };
}

/// The composer keeps `default` as a UI clear row. Provider CLIs reject that
/// literal, so the wire value is omitted and the harness applies its default.
export function requestedEffort(effort: string | null | undefined) {
  const value = (effort ?? "").trim();
  if (!value || value === "default") return undefined;
  return value;
}

export type FileMentionToken = {
  start: number;
  end: number;
  query: string;
};

/// Finds an active `@` mention at the cursor (a file path, or a `tab:<id>`
/// tab mention). Requires start-of-input or whitespace before `@` so email
/// addresses never trigger the picker, and stops on whitespace inside the token.
export function activeFileMention(
  prompt: string,
  cursor: number,
): FileMentionToken | null {
  const clamped = Math.max(0, Math.min(cursor, prompt.length));
  const prefix = prompt.slice(0, clamped);
  let start = clamped;
  while (start > 0 && !/\s/.test(prefix[start - 1] ?? "")) {
    start -= 1;
  }
  const token = prefix.slice(start, clamped);
  if (!token.startsWith("@")) return null;
  if (start > 0 && !/\s/.test(prompt[start - 1] ?? "")) return null;
  const query = token.slice(1);
  if (query.includes("@")) return null;
  return { start, end: clamped, query };
}

function applyToken(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  sigil: "@" | "$",
  value: string,
): { prompt: string; cursor: number } {
  const before = prompt.slice(0, mention.start);
  const after = prompt.slice(mention.end);
  const needsSpace = after.length === 0 || !/^\s/.test(after);
  const inserted = `${sigil}${value}${needsSpace ? " " : ""}`;
  return {
    prompt: `${before}${inserted}${after}`,
    cursor: before.length + inserted.length,
  };
}

/// Replaces the active `@query` token with `@<value> ` and returns the next
/// cursor. `value` is the file path or the `tab:<id>` mention body.
export function applyMention(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  value: string,
): { prompt: string; cursor: number } {
  return applyToken(prompt, mention, "@", value);
}

/// Replaces the active `@query` token with `@path ` and returns the next cursor.
export function applyFileMention(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  path: string,
): { prompt: string; cursor: number } {
  return applyMention(prompt, mention, path);
}

const SKILL_ENV_VARS = new Set(
  "PATH HOME USER SHELL PWD TMPDIR TEMP TMP LANG TERM XDG_CONFIG_HOME".split(" "),
);
const SKILL_NAME_CHARS = /^[A-Za-z0-9:_-]*$/;

/// Finds an active `$` skill token at the cursor. The `$` must start the
/// input or follow whitespace, and shell forms (`$HOME`, `$5`, `$(pwd)`,
/// `$?`, `$foo/bar`) stay literal like Orca's composer trigger.
export function activeSkillMention(
  prompt: string,
  cursor: number,
): FileMentionToken | null {
  const clamped = Math.max(0, Math.min(cursor, prompt.length));
  const prefix = prompt.slice(0, clamped);
  let start = clamped;
  while (start > 0 && !/\s/.test(prefix[start - 1] ?? "")) {
    start -= 1;
  }
  const token = prefix.slice(start, clamped);
  if (!token.startsWith("$")) return null;
  const query = token.slice(1);
  if (!SKILL_NAME_CHARS.test(query)) return null;
  if (query.length === 0) return { start, end: clamped, query };
  if (/^[0-9_-]/.test(query)) return null;
  if (!/[A-Za-z]/.test(query)) return null;
  if (SKILL_ENV_VARS.has(query)) return null;
  return { start, end: clamped, query };
}

/// Replaces the active `$query` token with `$name ` and returns the next cursor.
export function applySkillMention(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  name: string,
): { prompt: string; cursor: number } {
  return applyToken(prompt, mention, "$", name);
}

export type ComposerSendState = "ready" | "queue" | "running" | "handoff" | "sending";

/// Resolves the primary composer action for the next click. Mirrors T3 Code's
/// one primary control: send when idle, queue or steer while a turn runs with
/// text, a disabled running state without text, and a busy state while the
/// handoff check or the submit is in flight.
export function composerSendState(input: {
  prompt: string;
  sending: boolean;
  handoffBusy: boolean;
  handoffPending: boolean;
  turnRunning: boolean;
  queueLength: number;
  attaching?: boolean;
}) {
  const hasPrompt = input.prompt.trim().length > 0;
  const attaching = input.attaching === true;
  const disabled =
    !hasPrompt ||
    input.sending ||
    input.handoffBusy ||
    input.handoffPending ||
    attaching;
  if (input.handoffBusy) {
    return { state: "handoff" as const, label: "Checking handoff...", disabled };
  }
  if (input.sending) {
    return { state: "sending" as const, label: "Starting...", disabled };
  }
  if (attaching) {
    return { state: "attaching" as const, label: "Attaching...", disabled };
  }
  if (input.turnRunning) {
    return hasPrompt
      ? { state: "queue" as const, label: "Queue prompt", disabled }
      : { state: "running" as const, label: "Turn running...", disabled };
  }
  if (input.queueLength > 0) {
    return { state: "queue" as const, label: "Queue prompt", disabled };
  }
  return { state: "ready" as const, label: "Send prompt", disabled };
}

/// Whether a submit should enter the queue instead of starting directly (and
/// checking handoff preview). Only an active turn, an in-flight submit for the
/// same thread, or an existing queue forces queueing; an initial message read
/// poll on an idle opened thread must never skip handoff preview.
export function shouldQueueSubmit(input: {
  turnRunning: boolean;
  pendingSubmit: boolean;
  queueLength: number;
}): boolean {
  return input.turnRunning || input.pendingSubmit || input.queueLength > 0;
}
