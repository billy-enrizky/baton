import { describe, expect, it } from "bun:test";
import {
  INITIAL_REVIEW_ACTION,
  REVIEW_COMPOSER_KEY,
  REVIEW_PAGE_KEY,
  beginReviewAction,
  isReviewActionCurrent,
  reviewActionDone,
  reviewActionFailed,
  reviewActionRow,
  reviewNoteKey,
  type ReviewActionState,
} from "../src/workspace/reviewNotes";

const IDLE = { busy: false, failure: null };
const A = reviewNoteKey(1);
const B = reviewNoteKey(2);

function started(state: ReviewActionState, key: string, kind: "add" | "delete" | "send") {
  const begin = beginReviewAction(state, key, kind);
  expect(begin.started).toBe(true);
  return { state: begin.state, requestId: begin.requestId as number };
}

describe("review notes action model", () => {
  it("starts with every note, the composer, and the review bar idle", () => {
    expect(reviewActionRow(INITIAL_REVIEW_ACTION, A)).toEqual(IDLE);
    expect(reviewActionRow(INITIAL_REVIEW_ACTION, B)).toEqual(IDLE);
    expect(reviewActionRow(INITIAL_REVIEW_ACTION, REVIEW_COMPOSER_KEY)).toEqual(IDLE);
    expect(reviewActionRow(INITIAL_REVIEW_ACTION, REVIEW_PAGE_KEY)).toEqual(IDLE);
    expect(INITIAL_REVIEW_ACTION.notice).toBeNull();
  });

  it("starts a delete for one note only", () => {
    const { state, requestId } = started(INITIAL_REVIEW_ACTION, A, "delete");
    expect(requestId).toBe(1);
    expect(reviewActionRow(state, A).busy).toBe(true);
    expect(reviewActionRow(state, B).busy).toBe(false);
    expect(state.pending[A]?.kind).toBe("delete");
  });

  it("drops a repeat delete on the note that is already deleting", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const repeat = beginReviewAction(first.state, A, "delete");
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(isReviewActionCurrent(first.state, A, first.requestId)).toBe(true);
  });

  it("lets another note delete while the first note is deleting", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const second = started(first.state, B, "delete");
    expect(second.requestId).not.toBe(first.requestId);
    expect(reviewActionRow(second.state, A).busy).toBe(true);
    expect(reviewActionRow(second.state, B).busy).toBe(true);
  });

  it("lets the composer and Send run while a note is deleting", () => {
    const del = started(INITIAL_REVIEW_ACTION, A, "delete");
    const add = started(del.state, REVIEW_COMPOSER_KEY, "add");
    expect(reviewActionRow(add.state, A).busy).toBe(true);
    expect(reviewActionRow(add.state, REVIEW_COMPOSER_KEY).busy).toBe(true);
    const send = started(add.state, REVIEW_PAGE_KEY, "send");
    expect(reviewActionRow(send.state, REVIEW_PAGE_KEY).busy).toBe(true);
    expect(reviewActionRow(send.state, REVIEW_COMPOSER_KEY).busy).toBe(true);
  });

  it("done for the current request clears that note's spinner only", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const second = started(first.state, B, "delete");
    const done = reviewActionDone(second.state, A, first.requestId);
    expect(reviewActionRow(done, A)).toEqual(IDLE);
    expect(reviewActionRow(done, B).busy).toBe(true);
  });

  it("done with a stale request id changes nothing", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    expect(reviewActionDone(first.state, A, first.requestId + 1)).toBe(first.state);
  });

  it("a delete failure clears that note's spinner and keeps its note id and message", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const failed = reviewActionFailed(
      first.state,
      A,
      first.requestId,
      "delete",
      "Error: native host timed out (review-note-delete)",
      1,
    );
    expect(reviewActionRow(failed, A)).toEqual({
      busy: false,
      failure: {
        key: A,
        kind: "delete",
        message: "Error: native host timed out (review-note-delete)",
        noteId: 1,
      },
    });
    expect(reviewActionRow(failed, B)).toEqual(IDLE);
  });

  it("a failure with a stale request id changes nothing", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    expect(reviewActionFailed(first.state, A, first.requestId + 1, "delete", "stale", 1)).toBe(
      first.state,
    );
  });

  it("keeps a failure on one note when another note begins and succeeds", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const failed = reviewActionFailed(first.state, A, first.requestId, "delete", "boom", 1);
    const second = started(failed, B, "delete");
    const done = reviewActionDone(second.state, B, second.requestId);
    expect(reviewActionRow(done, A).failure?.message).toBe("boom");
    expect(reviewActionRow(done, B)).toEqual(IDLE);
  });

  it("begin clears only that key's own failure", () => {
    const first = started(INITIAL_REVIEW_ACTION, A, "delete");
    const failedA = reviewActionFailed(first.state, A, first.requestId, "delete", "boom", 1);
    const second = started(failedA, B, "delete");
    const failedB = reviewActionFailed(second.state, B, second.requestId, "delete", "bang", 2);
    const retried = started(failedB, A, "delete");
    expect(reviewActionRow(retried.state, A)).toEqual({ busy: true, failure: null });
    expect(reviewActionRow(retried.state, B).failure?.message).toBe("bang");
  });

  it("a send begin clears the previous send notice and other begins keep it", () => {
    const send = started(INITIAL_REVIEW_ACTION, REVIEW_PAGE_KEY, "send");
    const sent = reviewActionDone(send.state, REVIEW_PAGE_KEY, send.requestId, "Sent 2 review notes.");
    expect(sent.notice).toBe("Sent 2 review notes.");
    const deleteStart = started(sent, A, "delete");
    expect(deleteStart.state.notice).toBe("Sent 2 review notes.");
    const secondSend = started(deleteStart.state, REVIEW_PAGE_KEY, "send");
    expect(secondSend.state.notice).toBeNull();
  });

  it("a composer failure keeps its message for the open composer", () => {
    const add = started(INITIAL_REVIEW_ACTION, REVIEW_COMPOSER_KEY, "add");
    const failed = reviewActionFailed(
      add.state,
      REVIEW_COMPOSER_KEY,
      add.requestId,
      "add",
      "Error: native host timed out (review-note-add)",
    );
    expect(reviewActionRow(failed, REVIEW_COMPOSER_KEY)).toEqual({
      busy: false,
      failure: {
        key: REVIEW_COMPOSER_KEY,
        kind: "add",
        message: "Error: native host timed out (review-note-add)",
        noteId: null,
      },
    });
  });

  it("a send failure stays on the review bar and keeps the notes", () => {
    const send = started(INITIAL_REVIEW_ACTION, REVIEW_PAGE_KEY, "send");
    const failed = reviewActionFailed(send.state, REVIEW_PAGE_KEY, send.requestId, "send", "boom");
    expect(reviewActionRow(failed, REVIEW_PAGE_KEY)).toEqual({
      busy: false,
      failure: { key: REVIEW_PAGE_KEY, kind: "send", message: "boom", noteId: null },
    });
    expect(reviewActionRow(failed, A)).toEqual(IDLE);
  });
});
