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

/// Replaces the active `@query` token with `@<value> ` and returns the next
/// cursor. `value` is the file path or the `tab:<id>` mention body.
export function applyMention(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  value: string,
): { prompt: string; cursor: number } {
  const before = prompt.slice(0, mention.start);
  const after = prompt.slice(mention.end);
  const needsSpace = after.length === 0 || !/^\s/.test(after);
  const inserted = `@${value}${needsSpace ? " " : ""}`;
  return {
    prompt: `${before}${inserted}${after}`,
    cursor: before.length + inserted.length,
  };
}

/// Replaces the active `@query` token with `@path ` and returns the next cursor.
export function applyFileMention(
  prompt: string,
  mention: Pick<FileMentionToken, "start" | "end">,
  path: string,
): { prompt: string; cursor: number } {
  return applyMention(prompt, mention, path);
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
}) {
  const hasPrompt = input.prompt.trim().length > 0;
  const disabled =
    !hasPrompt || input.sending || input.handoffBusy || input.handoffPending;
  if (input.handoffBusy) {
    return { state: "handoff" as const, label: "Checking handoff...", disabled };
  }
  if (input.sending) {
    return { state: "sending" as const, label: "Starting...", disabled };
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
