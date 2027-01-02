/// One explicit lifecycle for answering a pending approval or question
/// (`respond` / `answer`). Every interaction (`approval:<request_id>` or
/// `question:<request_id>`) owns at most one in-flight answer: a repeat answer
/// for an interaction that is already answering is dropped, another
/// interaction can answer while the first keeps its spinner, only the newest
/// request id for an interaction clears its spinner or shows a result, a
/// failure ends that interaction's spinner and remembers the exact payload
/// Try again replays, and starting an answer or editing a question's answers
/// clears that interaction's previous failure.
///
/// The approvals and questions roster is one single-flight refresh per thread:
/// a refresh requested while one is in flight is queued once (never dropped
/// and never overlapping), a reply for an older request id or another thread
/// never paints, and a thread change invalidates every in-flight refresh while
/// keeping the request id counter monotonic.

import type { QuestionPrompt, QuestionRequest } from "./catalog";

export type InteractionAnswerPayload =
  | {
      kind: "approval";
      requestId: string;
      choice: string;
      idempotencyKey: string;
    }
  | {
      kind: "question";
      requestId: string;
      answers: Record<string, string | string[]>;
      idempotencyKey: string;
    };

export type InteractionAnswerState = {
  /// Monotonic id for the newest answer request across every interaction.
  seq: number;
  /// In-flight answer per interaction key.
  pending: Record<string, { requestId: number; payload: InteractionAnswerPayload }>;
  /// Newest failure per interaction key, with the payload Try again replays.
  failures: Record<string, { message: string; payload: InteractionAnswerPayload }>;
};

export const INITIAL_INTERACTION_ANSWER: InteractionAnswerState = {
  seq: 0,
  pending: {},
  failures: {},
};

/// Stable key for one pending interaction.
export function interactionAnswerKeyFor(
  kind: InteractionAnswerPayload["kind"],
  requestId: string,
): string {
  return `${kind}:${requestId}`;
}

export function interactionAnswerKey(payload: InteractionAnswerPayload): string {
  return interactionAnswerKeyFor(payload.kind, payload.requestId);
}

export function approvalAnswerPayload(
  requestId: string,
  choice: string,
  idempotencyKey: string,
): InteractionAnswerPayload {
  return { kind: "approval", requestId, choice, idempotencyKey };
}

/// One prompt's draft answer: the listed option ids picked so far and the
/// custom text typed in the custom field. A single-select prompt keeps at most
/// one pick and its custom text replaces the pick; a multi-select prompt keeps
/// every pick and appends the custom text as an extra answer.
export type QuestionDraft = {
  selected: string[];
  custom: string;
};

export const EMPTY_QUESTION_DRAFT: QuestionDraft = { selected: [], custom: "" };

/// The cap on listed multi-select options, or null when every option is open.
function questionSelectionLimit(prompt: QuestionPrompt): number | null {
  const limit = prompt.max_selections;
  return prompt.multi_select && typeof limit === "number" && limit >= 0 ? limit : null;
}

/// Whether an answer value names an offered option under the host's
/// `option_for_answer` rule: a non-empty exact id, then an `option-N` index,
/// then a label. Empty values and unknown ids name no option.
function answerNamesListedOption(prompt: QuestionPrompt, value: string): boolean {
  if (value === "") return false;
  if (
    prompt.options.some((option) => option.id !== "" && option.id === value)
  ) {
    return true;
  }
  if (value.startsWith("option-")) {
    const digits = value.slice("option-".length);
    if (/^\+?\d+$/.test(digits)) {
      const index = Number(digits);
      if (Number.isSafeInteger(index)) return index < prompt.options.length;
    }
  }
  return prompt.options.some((option) => option.label === value);
}

/// How many offered options the draft would send: its picks plus any custom
/// text that names an offered option, so the client and the host count the
/// same listed answers. Custom text that names no option stays outside the
/// cap.
export function questionDraftSelectionCount(
  prompt: QuestionPrompt,
  draft: QuestionDraft | undefined,
): number {
  return questionDraftAnswers(prompt, draft).filter((value) =>
    answerNamesListedOption(prompt, value),
  ).length;
}

/// True when the draft picks no more listed options than the prompt allows.
export function questionDraftWithinSelections(
  prompt: QuestionPrompt,
  draft: QuestionDraft | undefined,
): boolean {
  const limit = questionSelectionLimit(prompt);
  return limit === null || questionDraftSelectionCount(prompt, draft) <= limit;
}

/// Clicking a listed option. A single-select prompt replaces its pick and
/// clears custom text so the clicked option is the answer; a multi-select
/// prompt toggles the option and keeps custom text for submit. A capped
/// multi-select prompt refuses to add another pick once the cap is reached,
/// while still letting a picked option be cleared.
export function pickQuestionOption(
  prompt: QuestionPrompt,
  draft: QuestionDraft | undefined,
  optionId: string,
): QuestionDraft {
  const current = draft ?? EMPTY_QUESTION_DRAFT;
  if (!prompt.multi_select) return { selected: [optionId], custom: "" };
  if (current.selected.includes(optionId)) {
    return {
      selected: current.selected.filter((id) => id !== optionId),
      custom: current.custom,
    };
  }
  const limit = questionSelectionLimit(prompt);
  if (limit !== null && questionDraftSelectionCount(prompt, current) >= limit) {
    return current;
  }
  return { selected: [...current.selected, optionId], custom: current.custom };
}

/// Typing custom text. On a single-select prompt the text replaces the pick so
/// the typed answer is what submits; on a multi-select prompt the picks stay
/// and the text joins them on submit.
export function editQuestionCustom(
  prompt: QuestionPrompt,
  draft: QuestionDraft | undefined,
  text: string,
): QuestionDraft {
  const current = draft ?? EMPTY_QUESTION_DRAFT;
  if (prompt.multi_select) return { selected: current.selected, custom: text };
  return { selected: [], custom: text };
}

/// The answer values one prompt would send: its picked option ids in the
/// order the options appear (not the order they were clicked), plus the
/// trimmed custom text when it is non-empty. A single-select prompt sends at
/// most one value.
export function questionDraftAnswers(
  prompt: QuestionPrompt,
  draft: QuestionDraft | undefined,
): string[] {
  const current = draft ?? EMPTY_QUESTION_DRAFT;
  const custom = current.custom.trim();
  if (!prompt.multi_select) {
    if (custom !== "") return [custom];
    const picked = current.selected[0];
    return picked === undefined ? [] : [picked];
  }
  const picked = new Set(current.selected);
  const answers = prompt.options
    .filter((option) => picked.has(option.id))
    .map((option) => option.id);
  if (custom !== "") answers.push(custom);
  return answers;
}

/// True when every prompt of a question has an answer within its selection
/// cap, so the submit control can enable.
export function questionDraftReady(
  question: QuestionRequest,
  drafts: Record<string, QuestionDraft>,
): boolean {
  return question.questions.every(
    (prompt) =>
      questionDraftWithinSelections(prompt, drafts[prompt.id]) &&
      questionDraftAnswers(prompt, drafts[prompt.id]).length > 0,
  );
}

/// Builds the `answer` payload from the question's prompts and the answer
/// drafts so far. Any prompt without an answer returns null so the card
/// cannot send a partial answer.
export function questionAnswerPayload(
  question: QuestionRequest,
  drafts: Record<string, QuestionDraft>,
  idempotencyKey: string,
): InteractionAnswerPayload | null {
  const answers: Record<string, string | string[]> = {};
  for (const prompt of question.questions) {
    if (!questionDraftWithinSelections(prompt, drafts[prompt.id])) return null;
    const values = questionDraftAnswers(prompt, drafts[prompt.id]);
    const first = values[0];
    if (first === undefined) return null;
    answers[prompt.id] = prompt.multi_select ? values : first;
  }
  return { kind: "question", requestId: question.request_id, answers, idempotencyKey };
}

/// The socket command that carries this answer.
export function interactionAnswerCommand(payload: InteractionAnswerPayload): "respond" | "answer" {
  return payload.kind === "approval" ? "respond" : "answer";
}

/// The exact socket args for this answer. The idempotency key travels with
/// the payload so Try again replays the same request instead of sending a
/// second answer.
export function interactionAnswerArgs(
  payload: InteractionAnswerPayload,
): Record<string, unknown> {
  if (payload.kind === "approval") {
    return {
      request: payload.requestId,
      choice: payload.choice,
      idempotency_key: payload.idempotencyKey,
    };
  }
  return {
    request: payload.requestId,
    answers: payload.answers,
    idempotency_key: payload.idempotencyKey,
  };
}

function without<V>(record: Record<string, V>, key: string): Record<string, V> {
  if (record[key] === undefined) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

export type InteractionAnswerBegin = {
  requestId: number | null;
  state: InteractionAnswerState;
};

/// Starts one answer for its interaction. A repeat answer while that
/// interaction is already answering is dropped; a fresh answer clears that
/// interaction's previous failure and keeps every other interaction's spinner
/// and failure.
export function beginInteractionAnswer(
  state: InteractionAnswerState,
  payload: InteractionAnswerPayload,
): InteractionAnswerBegin {
  const key = interactionAnswerKey(payload);
  if (state.pending[key]) return { requestId: null, state };
  const requestId = state.seq + 1;
  return {
    requestId,
    state: {
      ...state,
      seq: requestId,
      pending: { ...state.pending, [key]: { requestId, payload } },
      failures: without(state.failures, key),
    },
  };
}

export function isInteractionAnswerCurrent(
  state: InteractionAnswerState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// A success reply for an interaction clears that interaction's spinner.
export function interactionAnswerDone(
  state: InteractionAnswerState,
  key: string,
  requestId: number,
): InteractionAnswerState {
  if (!isInteractionAnswerCurrent(state, key, requestId)) return state;
  return { ...state, pending: without(state.pending, key) };
}

/// A failure reply for an interaction clears that interaction's spinner and
/// shows the error on that interaction only, keeping the payload for Try again.
export function interactionAnswerFailed(
  state: InteractionAnswerState,
  key: string,
  requestId: number,
  message: string,
): InteractionAnswerState {
  const pending = state.pending[key];
  if (!pending || pending.requestId !== requestId) return state;
  return {
    ...state,
    pending: without(state.pending, key),
    failures: { ...state.failures, [key]: { message, payload: pending.payload } },
  };
}

/// Clears one interaction's failure when the user edits its answers.
export function clearInteractionAnswerFailure(
  state: InteractionAnswerState,
  key: string,
): InteractionAnswerState {
  if (state.failures[key] === undefined) return state;
  return { ...state, failures: without(state.failures, key) };
}

/// Drops every pending answer and failure whose interaction is no longer in
/// the roster.
export function pruneInteractionAnswers(
  state: InteractionAnswerState,
  keys: readonly string[],
): InteractionAnswerState {
  const keep = new Set(keys);
  const pending = Object.fromEntries(
    Object.entries(state.pending).filter(([key]) => keep.has(key)),
  );
  const failures = Object.fromEntries(
    Object.entries(state.failures).filter(([key]) => keep.has(key)),
  );
  const pendingChanged = Object.keys(pending).length !== Object.keys(state.pending).length;
  const failuresChanged = Object.keys(failures).length !== Object.keys(state.failures).length;
  if (!pendingChanged && !failuresChanged) return state;
  return { ...state, pending, failures };
}

/// A thread change clears every pending answer and failure while keeping `seq`
/// monotonic so a late reply never matches a fresh answer.
export function resetInteractionAnswers(
  state: InteractionAnswerState,
): InteractionAnswerState {
  if (
    Object.keys(state.pending).length === 0 &&
    Object.keys(state.failures).length === 0
  ) {
    return state;
  }
  return { ...state, pending: {}, failures: {} };
}

export type InteractionAnswerView = {
  busy: boolean;
  pending: InteractionAnswerPayload | null;
  error: string | null;
};

export function interactionAnswerView(
  state: InteractionAnswerState,
  key: string,
): InteractionAnswerView {
  return {
    busy: state.pending[key] !== undefined,
    pending: state.pending[key]?.payload ?? null,
    error: state.failures[key]?.message ?? null,
  };
}

/// True when any interaction of one kind is answering, so its section header
/// can show the busy spinner without the other section joining in.
export function interactionSectionBusy(
  state: InteractionAnswerState,
  kind: InteractionAnswerPayload["kind"],
): boolean {
  const prefix = `${kind}:`;
  return Object.keys(state.pending).some((key) => key.startsWith(prefix));
}

export type InteractionRosterRequest = { requestId: number; threadId: string };

export type InteractionRosterState = {
  /// Monotonic id across refreshes; reset advances it so an in-flight reply
  /// never paints the new thread.
  seq: number;
  /// The one in-flight roster refresh, or null when idle.
  pending: InteractionRosterRequest | null;
  /// The thread that wants another refresh once the in-flight one settles.
  queued: string | null;
};

export const INITIAL_INTERACTION_ROSTER: InteractionRosterState = {
  seq: 0,
  pending: null,
  queued: null,
};

export type InteractionRosterBegin = {
  state: InteractionRosterState;
  request: InteractionRosterRequest | null;
};

/// Result of one roster refresh, including the queued follow-up that a caller
/// waited on and the failure detail when the approvals or questions read failed.
export type InteractionRosterOutcome =
  | { kind: "queued" }
  | { kind: "cancelled" }
  | { kind: "fresh"; keys: string[] }
  | { kind: "failed"; detail: string };

/// What an accepted answer should do once its roster confirmation settles.
export type InteractionAnswerConfirmation =
  | { kind: "done" }
  | { kind: "pending" }
  | { kind: "failed"; detail: string }
  | { kind: "cancelled" };

export function interactionAnswerAfterRoster(
  outcome: InteractionRosterOutcome,
  key: string,
): InteractionAnswerConfirmation {
  if (outcome.kind === "fresh") {
    return outcome.keys.includes(key) ? { kind: "pending" } : { kind: "done" };
  }
  if (outcome.kind === "failed") return { kind: "failed", detail: outcome.detail };
  return { kind: "cancelled" };
}

/// Starts a roster refresh for a thread, or queues one follow-up when a
/// refresh is already in flight so a poll tick can never starve the roster and
/// a post-answer refresh is not lost.
export function beginInteractionRoster(
  state: InteractionRosterState,
  threadId: string,
): InteractionRosterBegin {
  if (state.pending) {
    if (state.queued === threadId) return { state, request: null };
    return { state: { ...state, queued: threadId }, request: null };
  }
  const requestId = state.seq + 1;
  return {
    state: {
      ...state,
      seq: requestId,
      pending: { requestId, threadId },
      queued: null,
    },
    request: { requestId, threadId },
  };
}

/// A roster reply paints only when it is the in-flight refresh for the thread
/// on screen.
export function isInteractionRosterCurrent(
  state: InteractionRosterState,
  request: InteractionRosterRequest,
  currentThreadId: string | null,
): boolean {
  return (
    state.pending?.requestId === request.requestId &&
    request.threadId === currentThreadId
  );
}

/// Settles the in-flight roster refresh and returns the queued follow-up
/// thread, if any.
export function finishInteractionRoster(
  state: InteractionRosterState,
  request: InteractionRosterRequest,
): { state: InteractionRosterState; next: string | null } {
  if (state.pending?.requestId !== request.requestId) {
    return { state, next: null };
  }
  return { state: { ...state, pending: null, queued: null }, next: state.queued };
}

/// A thread change invalidates the in-flight roster refresh and any queued
/// follow-up while keeping the request id counter monotonic.
export function resetInteractionRoster(
  state: InteractionRosterState,
): InteractionRosterState {
  if (state.pending === null && state.queued === null) return state;
  return { seq: state.seq + 1, pending: null, queued: null };
}
