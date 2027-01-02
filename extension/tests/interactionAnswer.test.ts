import { describe, expect, it } from "bun:test";
import type { QuestionPrompt, QuestionRequest } from "../src/workspace/catalog";
import {
  EMPTY_QUESTION_DRAFT,
  INITIAL_INTERACTION_ANSWER,
  INITIAL_INTERACTION_ROSTER,
  approvalAnswerPayload,
  editQuestionCustom,
  interactionAnswerAfterRoster,
  beginInteractionAnswer,
  beginInteractionRoster,
  clearInteractionAnswerFailure,
  finishInteractionRoster,
  interactionAnswerArgs,
  interactionAnswerCommand,
  interactionAnswerDone,
  interactionAnswerFailed,
  interactionAnswerKey,
  interactionAnswerKeyFor,
  interactionAnswerView,
  interactionSectionBusy,
  isInteractionAnswerCurrent,
  isInteractionRosterCurrent,
  pickQuestionOption,
  pruneInteractionAnswers,
  questionAnswerPayload,
  questionDraftAnswers,
  questionDraftReady,
  questionDraftSelectionCount,
  questionDraftWithinSelections,
  resetInteractionAnswers,
  resetInteractionRoster,
  type QuestionDraft,
} from "../src/workspace/interactionAnswer";

const QUESTION: QuestionRequest = {
  request_id: "question-1",
  thread_id: "thread-1",
  questions: [
    {
      id: "q1",
      header: "Choice",
      question: "Pick a path",
      options: [
        { id: "alpha", label: "Alpha", description: "First" },
        { id: "beta", label: "Beta", description: "Second" },
      ],
      allow_custom: false,
      multi_select: false,
      secret: false,
      single_line: true,
    },
    {
      id: "q2",
      header: "Extras",
      question: "Pick extras",
      options: [{ id: "one", label: "One", description: "" }],
      allow_custom: false,
      multi_select: true,
      secret: false,
      single_line: true,
    },
  ],
};

const singleCustom: QuestionPrompt = {
  id: "s",
  header: "Single",
  question: "Pick one",
  options: [
    { id: "alpha", label: "Alpha", description: "" },
    { id: "beta", label: "Beta", description: "" },
  ],
  allow_custom: true,
  multi_select: false,
  secret: false,
  single_line: true,
};

const multiCustom: QuestionPrompt = {
  ...singleCustom,
  id: "m",
  multi_select: true,
};

const cappedMulti: QuestionPrompt = {
  ...multiCustom,
  id: "c",
  max_selections: 1,
};

function draft(selected: string[], custom = ""): QuestionDraft {
  return { selected, custom };
}

const accept = approvalAnswerPayload("approval-1", "accept", "key-a");
const deny = approvalAnswerPayload("approval-1", "deny", "key-b");
const answer = questionAnswerPayload(
  QUESTION,
  { q1: draft(["alpha"]), q2: draft(["one"]) },
  "key-c",
);
if (!answer) throw new Error("fixture answer did not build");

const ACCEPT_KEY = interactionAnswerKey(accept);
const QUESTION_KEY = interactionAnswerKey(answer);

describe("interaction answer payloads", () => {
  it("keys an interaction by kind and request id", () => {
    expect(ACCEPT_KEY).toBe("approval:approval-1");
    expect(QUESTION_KEY).toBe("question:question-1");
    expect(interactionAnswerKeyFor("approval", "approval-1")).toBe(ACCEPT_KEY);
  });

  it("maps an approval to its respond args and a question to its answer args", () => {
    expect(interactionAnswerCommand(accept)).toBe("respond");
    expect(interactionAnswerCommand(answer)).toBe("answer");
    expect(interactionAnswerArgs(accept)).toEqual({
      request: "approval-1",
      choice: "accept",
      idempotency_key: "key-a",
    });
    expect(interactionAnswerArgs(answer)).toEqual({
      request: "question-1",
      answers: { q1: "alpha", q2: ["one"] },
      idempotency_key: "key-c",
    });
  });

  it("refuses a partial question answer", () => {
    expect(
      questionAnswerPayload(QUESTION, { q1: draft(["alpha"]) }, "key"),
    ).toBeNull();
    expect(
      questionAnswerPayload(QUESTION, { q1: draft(["alpha"]), q2: draft([]) }, "key"),
    ).toBeNull();
    expect(answer).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { q1: "alpha", q2: ["one"] },
      idempotencyKey: "key-c",
    });
  });
});

describe("question answer drafts", () => {
  it("picks one option for a single-select prompt and replaces the pick", () => {
    const first = pickQuestionOption(singleCustom, undefined, "alpha");
    expect(first).toEqual(draft(["alpha"]));
    expect(pickQuestionOption(singleCustom, first, "beta")).toEqual(draft(["beta"]));
    expect(EMPTY_QUESTION_DRAFT).toEqual(draft([]));
  });

  it("toggles a listed option for a multi-select prompt", () => {
    const first = pickQuestionOption(multiCustom, undefined, "alpha");
    expect(first).toEqual(draft(["alpha"]));
    const both = pickQuestionOption(multiCustom, first, "beta");
    expect(both).toEqual(draft(["alpha", "beta"]));
    expect(pickQuestionOption(multiCustom, both, "alpha")).toEqual(draft(["beta"]));
    expect(pickQuestionOption(multiCustom, draft(["beta"]), "beta")).toEqual(draft([]));
  });

  it("caps a multi-select draft at its max selections", () => {
    const first = pickQuestionOption(cappedMulti, undefined, "alpha");
    expect(first).toEqual(draft(["alpha"]));
    expect(pickQuestionOption(cappedMulti, first, "beta")).toEqual(draft(["alpha"]));
    expect(questionDraftSelectionCount(cappedMulti, draft(["alpha", "beta"]))).toBe(2);
    expect(questionDraftWithinSelections(cappedMulti, draft(["alpha", "beta"]))).toBe(false);
    expect(questionDraftWithinSelections(cappedMulti, draft(["alpha"]))).toBe(true);
    expect(questionDraftWithinSelections(cappedMulti, draft([], "own path"))).toBe(true);
    expect(questionDraftSelectionCount(cappedMulti, draft(["alpha"], "Beta"))).toBe(2);
    expect(questionDraftWithinSelections(cappedMulti, draft(["alpha"], "Beta"))).toBe(false);
    expect(questionDraftWithinSelections(cappedMulti, draft(["alpha"], "beta"))).toBe(false);
    expect(
      questionAnswerPayload(
        { ...QUESTION, questions: [cappedMulti] },
        { c: draft(["alpha"], "Beta") },
        "key-cap-label",
      ),
    ).toBeNull();
    expect(questionDraftWithinSelections(cappedMulti, draft(["alpha"], "own path"))).toBe(true);
    expect(
      questionDraftReady(
        { ...QUESTION, questions: [cappedMulti] },
        { c: draft(["alpha", "beta"]) },
      ),
    ).toBe(false);
    expect(
      questionAnswerPayload(
        { ...QUESTION, questions: [cappedMulti] },
        { c: draft(["alpha", "beta"]) },
        "key-cap-over",
      ),
    ).toBeNull();
    expect(
      questionAnswerPayload(
        { ...QUESTION, questions: [cappedMulti] },
        { c: draft(["alpha"], "own path") },
        "key-cap-ok",
      ),
    ).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { c: ["alpha", "own path"] },
      idempotencyKey: "key-cap-ok",
    });
    expect(pickQuestionOption(cappedMulti, first, "alpha")).toEqual(draft([]));
  });

  it("treats a null max selections as uncapped", () => {
    const uncapped = { ...multiCustom, max_selections: null };
    expect(questionDraftWithinSelections(uncapped, draft(["alpha", "beta"]))).toBe(true);
    expect(
      questionAnswerPayload(
        { ...QUESTION, questions: [uncapped] },
        { m: draft(["alpha", "beta"]) },
        "key-top",
      ),
    ).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { m: ["alpha", "beta"] },
      idempotencyKey: "key-top",
    });
  });

  it("clears custom text when a single-select option is picked", () => {
    const typed = editQuestionCustom(singleCustom, draft(["alpha"]), "own path");
    expect(typed).toEqual(draft([], "own path"));
    expect(pickQuestionOption(singleCustom, typed, "beta")).toEqual(draft(["beta"]));
  });

  it("clears a single-select pick when custom text is typed", () => {
    const picked = draft(["alpha"]);
    expect(editQuestionCustom(singleCustom, picked, "own path")).toEqual(
      draft([], "own path"),
    );
    expect(editQuestionCustom(singleCustom, picked, "")).toEqual(draft([], ""));
  });

  it("keeps multi-select picks when custom text is edited", () => {
    const picked = draft(["alpha", "beta"]);
    expect(editQuestionCustom(multiCustom, picked, "own path")).toEqual(
      draft(["alpha", "beta"], "own path"),
    );
    expect(pickQuestionOption(multiCustom, draft(["alpha"], "own path"), "beta")).toEqual(
      draft(["alpha", "beta"], "own path"),
    );
  });

  it("sends multi-select picks in option order plus trimmed custom text", () => {
    expect(questionDraftAnswers(multiCustom, draft(["beta", "alpha"], "  own path  "))).toEqual(
      ["alpha", "beta", "own path"],
    );
    const payload = questionAnswerPayload(
      { ...QUESTION, questions: [multiCustom] },
      { m: draft(["beta", "alpha"], "  own path  ") },
      "key-m",
    );
    expect(payload).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { m: ["alpha", "beta", "own path"] },
      idempotencyKey: "key-m",
    });
  });

  it("sends custom text alone for a multi-select prompt", () => {
    expect(questionDraftAnswers(multiCustom, draft([], "  own path  "))).toEqual([
      "own path",
    ]);
    const payload = questionAnswerPayload(
      { ...QUESTION, questions: [multiCustom] },
      { m: draft([], "  own path  ") },
      "key-mc",
    );
    expect(payload).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { m: ["own path"] },
      idempotencyKey: "key-mc",
    });
    expect(
      questionDraftReady({ ...QUESTION, questions: [multiCustom] }, { m: draft([], "own") }),
    ).toBe(true);
  });

  it("sends trimmed custom text alone for a single-select prompt", () => {
    const payload = questionAnswerPayload(
      { ...QUESTION, questions: [singleCustom] },
      { s: draft([], "  own path  ") },
      "key-s",
    );
    expect(payload).toEqual({
      kind: "question",
      requestId: "question-1",
      answers: { s: "own path" },
      idempotencyKey: "key-s",
    });
  });

  it("treats whitespace-only custom text as no answer", () => {
    expect(questionDraftAnswers(singleCustom, draft([], "   "))).toEqual([]);
    expect(questionDraftAnswers(multiCustom, draft([], "   "))).toEqual([]);
    expect(
      questionAnswerPayload(
        { ...QUESTION, questions: [singleCustom] },
        { s: draft([], "   ") },
        "key-blank",
      ),
    ).toBeNull();
  });

  it("needs an answer for every prompt before the question is ready", () => {
    const question: QuestionRequest = {
      ...QUESTION,
      questions: [singleCustom, multiCustom],
    };
    expect(questionDraftReady(question, {})).toBe(false);
    expect(questionDraftReady(question, { s: draft(["alpha"]) })).toBe(false);
    expect(questionDraftReady(question, { m: draft(["beta"]) })).toBe(false);
    expect(questionDraftReady(question, { s: draft([], "own"), m: draft([]) })).toBe(
      false,
    );
    expect(
      questionDraftReady(question, { s: draft(["alpha"]), m: draft(["beta"]) }),
    ).toBe(true);
    expect(
      questionDraftReady(question, { s: draft([], "own"), m: draft(["beta"], "more") }),
    ).toBe(true);
  });
});

describe("interaction answer lifecycle", () => {
  it("starts idle with no spinner or error", () => {
    expect(interactionAnswerView(INITIAL_INTERACTION_ANSWER, ACCEPT_KEY)).toEqual({
      busy: false,
      pending: null,
      error: null,
    });
    expect(interactionSectionBusy(INITIAL_INTERACTION_ANSWER, "approval")).toBe(false);
  });

  it("starts one answer with a new request id and exposes its payload", () => {
    const started = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    expect(started.requestId).toBe(1);
    const view = interactionAnswerView(started.state, ACCEPT_KEY);
    expect(view.busy).toBe(true);
    expect(view.pending).toEqual(accept);
    expect(view.error).toBeNull();
    expect(interactionSectionBusy(started.state, "approval")).toBe(true);
    expect(interactionSectionBusy(started.state, "question")).toBe(false);
  });

  it("drops a repeat answer for the interaction that is already answering", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const repeat = beginInteractionAnswer(first.state, deny);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(interactionAnswerView(repeat.state, ACCEPT_KEY).pending).toEqual(accept);
  });

  it("answers another interaction while the first keeps its spinner", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const second = beginInteractionAnswer(first.state, answer);
    expect(second.requestId).toBe(2);
    expect(interactionAnswerView(second.state, ACCEPT_KEY).busy).toBe(true);
    expect(interactionAnswerView(second.state, QUESTION_KEY).busy).toBe(true);
    expect(interactionSectionBusy(second.state, "approval")).toBe(true);
    expect(interactionSectionBusy(second.state, "question")).toBe(true);
    expect(isInteractionAnswerCurrent(second.state, ACCEPT_KEY, 1)).toBe(true);
    expect(isInteractionAnswerCurrent(second.state, QUESTION_KEY, 2)).toBe(true);
  });

  it("clears only that interaction's spinner on success", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const second = beginInteractionAnswer(first.state, answer);
    const done = interactionAnswerDone(second.state, ACCEPT_KEY, 1);
    expect(interactionAnswerView(done, ACCEPT_KEY).busy).toBe(false);
    expect(interactionAnswerView(done, QUESTION_KEY).busy).toBe(true);
    expect(isInteractionAnswerCurrent(done, ACCEPT_KEY, 1)).toBe(false);
  });

  it("ignores a stale success reply", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const stale = interactionAnswerDone(first.state, ACCEPT_KEY, 7);
    expect(stale).toBe(first.state);
    expect(interactionAnswerView(stale, ACCEPT_KEY).busy).toBe(true);
  });

  it("shows a failure on its own interaction with the exact payload for Try again", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const second = beginInteractionAnswer(first.state, answer);
    const failed = interactionAnswerFailed(second.state, ACCEPT_KEY, 1, "timeout");
    expect(interactionAnswerView(failed, ACCEPT_KEY)).toEqual({
      busy: false,
      pending: null,
      error: "timeout",
    });
    expect(interactionAnswerView(failed, QUESTION_KEY).busy).toBe(true);
    expect(interactionAnswerView(failed, QUESTION_KEY).error).toBeNull();
    expect(failed.failures[ACCEPT_KEY]?.payload).toEqual(accept);
  });

  it("ignores a stale failure reply", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const stale = interactionAnswerFailed(first.state, ACCEPT_KEY, 9, "timeout");
    expect(stale).toBe(first.state);
    expect(interactionAnswerView(stale, ACCEPT_KEY).busy).toBe(true);
    expect(interactionAnswerView(stale, ACCEPT_KEY).error).toBeNull();
  });

  it("clears that interaction's previous failure when a fresh answer starts", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const failed = interactionAnswerFailed(first.state, ACCEPT_KEY, 1, "timeout");
    const retry = beginInteractionAnswer(failed, accept);
    expect(retry.requestId).toBe(2);
    expect(interactionAnswerView(retry.state, ACCEPT_KEY).error).toBeNull();
    expect(interactionAnswerView(retry.state, ACCEPT_KEY).busy).toBe(true);
  });

  it("keeps the other interaction's failure when a fresh answer starts", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const failed = interactionAnswerFailed(first.state, ACCEPT_KEY, 1, "timeout");
    const other = beginInteractionAnswer(failed, answer);
    expect(interactionAnswerView(other.state, ACCEPT_KEY).error).toBe("timeout");
    expect(interactionAnswerView(other.state, QUESTION_KEY).busy).toBe(true);
  });

  it("clears a failure when the user edits the question's answers", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, answer);
    const failed = interactionAnswerFailed(first.state, QUESTION_KEY, 1, "timeout");
    const cleared = clearInteractionAnswerFailure(failed, QUESTION_KEY);
    expect(interactionAnswerView(cleared, QUESTION_KEY).error).toBeNull();
    expect(clearInteractionAnswerFailure(cleared, QUESTION_KEY)).toBe(cleared);
  });

  it("prunes answers whose interaction left the roster", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const second = beginInteractionAnswer(first.state, answer);
    const failed = interactionAnswerFailed(second.state, ACCEPT_KEY, 1, "timeout");
    const pruned = pruneInteractionAnswers(failed, [QUESTION_KEY]);
    expect(interactionAnswerView(pruned, ACCEPT_KEY)).toEqual({
      busy: false,
      pending: null,
      error: null,
    });
    expect(interactionAnswerView(pruned, QUESTION_KEY).busy).toBe(true);
    expect(pruneInteractionAnswers(pruned, [QUESTION_KEY])).toBe(pruned);
  });

  it("prunes an in-flight answer when its interaction leaves the roster", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const second = beginInteractionAnswer(first.state, answer);
    const pruned = pruneInteractionAnswers(second.state, [QUESTION_KEY]);
    expect(interactionAnswerView(pruned, ACCEPT_KEY).busy).toBe(false);
    expect(interactionAnswerView(pruned, QUESTION_KEY).busy).toBe(true);
    expect(interactionAnswerDone(pruned, ACCEPT_KEY, 1)).toBe(pruned);
  });

  it("clears pending and failures on a thread switch without rewinding seq", () => {
    const first = beginInteractionAnswer(INITIAL_INTERACTION_ANSWER, accept);
    const failed = interactionAnswerFailed(first.state, ACCEPT_KEY, 1, "timeout");
    const second = beginInteractionAnswer(failed, answer);
    const reset = resetInteractionAnswers(second.state);
    expect(interactionAnswerView(reset, QUESTION_KEY).busy).toBe(false);
    expect(interactionAnswerView(reset, ACCEPT_KEY).error).toBeNull();
    expect(reset.seq).toBe(2);
    expect(interactionAnswerDone(reset, QUESTION_KEY, 2)).toBe(reset);
    const next = beginInteractionAnswer(reset, accept);
    expect(next.requestId).toBe(3);
    expect(resetInteractionAnswers(reset)).toBe(reset);
  });
});

describe("interaction answer roster confirmation", () => {
  it("finishes an answer whose interaction left the fresh roster", () => {
    expect(
      interactionAnswerAfterRoster({ kind: "fresh", keys: [QUESTION_KEY] }, ACCEPT_KEY),
    ).toEqual({ kind: "done" });
  });

  it("keeps the answer pending while the fresh roster still lists it", () => {
    expect(
      interactionAnswerAfterRoster({ kind: "fresh", keys: [ACCEPT_KEY] }, ACCEPT_KEY),
    ).toEqual({ kind: "pending" });
  });

  it("keeps the roster failure detail retryable", () => {
    expect(
      interactionAnswerAfterRoster(
        { kind: "failed", detail: "Error: native host timed out (approvals)" },
        ACCEPT_KEY,
      ),
    ).toEqual({
      kind: "failed",
      detail: "Error: native host timed out (approvals)",
    });
  });

  it("ignores a queued or cancelled roster result", () => {
    expect(interactionAnswerAfterRoster({ kind: "queued" }, ACCEPT_KEY)).toEqual({
      kind: "cancelled",
    });
    expect(interactionAnswerAfterRoster({ kind: "cancelled" }, ACCEPT_KEY)).toEqual({
      kind: "cancelled",
    });
  });
});

describe("interaction roster refresh", () => {
  it("starts one refresh and queues at most one follow-up while it is in flight", () => {
    const first = beginInteractionRoster(INITIAL_INTERACTION_ROSTER, "thread-a");
    expect(first.request).toEqual({ requestId: 1, threadId: "thread-a" });
    const second = beginInteractionRoster(first.state, "thread-a");
    expect(second.request).toBeNull();
    expect(second.state.queued).toBe("thread-a");
    const repeat = beginInteractionRoster(second.state, "thread-a");
    expect(repeat.request).toBeNull();
    expect(repeat.state).toBe(second.state);
    const finished = finishInteractionRoster(second.state, first.request!);
    expect(finished.next).toBe("thread-a");
    expect(finished.state.pending).toBeNull();
  });

  it("queues one follow-up for a refresh request that arrives while one is in flight", () => {
    const first = beginInteractionRoster(INITIAL_INTERACTION_ROSTER, "thread-a");
    const queued = beginInteractionRoster(first.state, "thread-b");
    expect(queued.request).toBeNull();
    expect(queued.state.queued).toBe("thread-b");
    const finished = finishInteractionRoster(queued.state, first.request!);
    expect(finished.next).toBe("thread-b");
    expect(finished.state.pending).toBeNull();
    expect(finished.state.queued).toBeNull();
    const followUp = beginInteractionRoster(finished.state, "thread-b");
    expect(followUp.request).toEqual({ requestId: 2, threadId: "thread-b" });
  });

  it("paints only the in-flight refresh for the thread on screen", () => {
    const first = beginInteractionRoster(INITIAL_INTERACTION_ROSTER, "thread-a");
    expect(isInteractionRosterCurrent(first.state, first.request!, "thread-a")).toBe(true);
    expect(isInteractionRosterCurrent(first.state, first.request!, "thread-b")).toBe(false);
    const stale = { requestId: 0, threadId: "thread-a" };
    expect(isInteractionRosterCurrent(first.state, stale, "thread-a")).toBe(false);
  });

  it("a thread change invalidates the in-flight refresh and its queue", () => {
    const first = beginInteractionRoster(INITIAL_INTERACTION_ROSTER, "thread-a");
    const queued = beginInteractionRoster(first.state, "thread-a");
    const reset = resetInteractionRoster(queued.state);
    expect(reset.seq).toBe(2);
    expect(reset.pending).toBeNull();
    expect(reset.queued).toBeNull();
    expect(isInteractionRosterCurrent(reset, first.request!, "thread-a")).toBe(false);
    const finished = finishInteractionRoster(reset, first.request!);
    expect(finished.next).toBeNull();
    expect(finished.state).toBe(reset);
    const fresh = beginInteractionRoster(reset, "thread-b");
    expect(fresh.request).toEqual({ requestId: 3, threadId: "thread-b" });
    expect(resetInteractionRoster(INITIAL_INTERACTION_ROSTER)).toBe(
      INITIAL_INTERACTION_ROSTER,
    );
  });
});
