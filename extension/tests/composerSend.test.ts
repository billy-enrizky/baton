import { describe, expect, test } from "bun:test";
import {
  INITIAL_COMPOSER_SEND,
  beginComposerSend,
  cancelComposerHandoff,
  clearComposerSendFailure,
  composerSendAwaiting,
  composerSendChecking,
  composerSendConfirmHandoff,
  composerSendDelivery,
  composerSendDelivering,
  composerSendDone,
  composerSendDraftOf,
  composerSendFailed,
  composerSendThread,
  composerSendView,
  editComposerSendPrompt,
  isComposerSendCurrent,
  resetComposerSend,
  retryComposerSend,
  type ComposerHandoff,
  type ComposerSendDelivery,
  type ComposerSendState,
} from "../src/workspace/composerSend";

function handoff(overrides: Partial<ComposerHandoff> = {}): ComposerHandoff {
  return {
    payload: "earlier turns",
    unseen: 2,
    prompt: "continue",
    reply: null,
    ...overrides,
  };
}

function delivery(overrides: Partial<ComposerSendDelivery> = {}): ComposerSendDelivery {
  return {
    command: "submit",
    threadId: "thread-a",
    text: "continue",
    skipHandoff: false,
    idempotencyKey: "key-1",
    reply: null,
    sourceKey: "thread-a",
    ...overrides,
  };
}

function awaitingState(requestId = 1): ComposerSendState {
  const began = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "continue");
  expect(began.requestId).toBe(requestId);
  const checking = composerSendChecking(began.state, requestId);
  return composerSendAwaiting(checking, requestId, handoff());
}

function deliveringState(requestId = 1): ComposerSendState {
  const began = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "continue");
  expect(began.requestId).toBe(requestId);
  return composerSendDelivering(began.state, requestId);
}

describe("composer send state machine", () => {
  test("starts idle with no handoff, delivery, or failure", () => {
    expect(INITIAL_COMPOSER_SEND).toEqual({
      phase: "idle",
      requestId: 0,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
      detached: [],
    });
    expect(isComposerSendCurrent(INITIAL_COMPOSER_SEND, 0)).toBe(false);
    expect(isComposerSendCurrent(INITIAL_COMPOSER_SEND, 1)).toBe(false);
    expect(composerSendView(INITIAL_COMPOSER_SEND)).toEqual({
      busy: false,
      sending: false,
      handoffBusy: false,
      handoffPending: false,
      handoff: null,
      error: null,
    });
  });

  test("starts one run with a monotonic id and drops a second while it runs", () => {
    const first = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "hello");
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(first.state).toMatchObject({
      phase: "preparing",
      requestId: 1,
      draftKey: "thread-a",
      draft: "hello",
      handoff: null,
      delivery: null,
      error: null,
    });
    expect(composerSendView(first.state)).toEqual({
      busy: true,
      sending: true,
      handoffBusy: false,
      handoffPending: false,
      handoff: null,
      error: null,
    });
    for (const state of [
      first.state,
      composerSendChecking(first.state, 1),
      awaitingState(1),
      deliveringState(1),
    ]) {
      const second = beginComposerSend(state, "thread-a", "again");
      expect(second.started).toBe(false);
      expect(second.requestId).toBeNull();
      expect(second.state).toBe(state);
    }
  });

  test("moves through the handoff check and waits for a decision", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "continue");
    const checking = composerSendChecking(began.state, 1);
    expect(checking.phase).toBe("checking");
    expect(composerSendView(checking)).toMatchObject({
      busy: true,
      sending: false,
      handoffBusy: true,
      handoffPending: false,
    });
    const awaiting = composerSendAwaiting(checking, 1, handoff());
    expect(awaiting).toMatchObject({
      phase: "awaiting",
      requestId: 1,
      draftKey: "thread-a",
      draft: "continue",
      delivery: null,
      error: null,
    });
    expect(composerSendView(awaiting)).toEqual({
      busy: true,
      sending: false,
      handoffBusy: false,
      handoffPending: true,
      handoff: handoff(),
      error: null,
    });
  });

  test("confirming the handoff starts its delivery under a new id", () => {
    const awaiting = awaitingState(1);
    const confirmed = composerSendConfirmHandoff(awaiting, "continue");
    expect(confirmed.started).toBe(true);
    expect(confirmed.requestId).toBe(2);
    expect(confirmed.state).toMatchObject({
      phase: "delivering",
      requestId: 2,
      draftKey: "thread-a",
      draft: "continue",
      handoff: null,
      delivery: null,
      error: null,
    });
    expect(isComposerSendCurrent(confirmed.state, 1)).toBe(false);
    expect(isComposerSendCurrent(confirmed.state, 2)).toBe(true);
    const again = composerSendConfirmHandoff(confirmed.state, "continue");
    expect(again.started).toBe(false);
    expect(again.state).toBe(confirmed.state);
    expect(composerSendConfirmHandoff(INITIAL_COMPOSER_SEND, "x").started).toBe(false);
    expect(
      composerSendConfirmHandoff(beginComposerSend(INITIAL_COMPOSER_SEND, "t", "x").state, "x")
        .started,
    ).toBe(false);
  });

  test("a run delivers straight from preparing or from a preview that needs none", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "new", "hello");
    const fromPreparing = composerSendDelivering(began.state, 1);
    expect(fromPreparing.phase).toBe("delivering");
    const fromChecking = composerSendDelivering(
      composerSendChecking(began.state, 1),
      1,
    );
    expect(fromChecking.phase).toBe("delivering");
    expect(composerSendDelivering(INITIAL_COMPOSER_SEND, 1)).toBe(INITIAL_COMPOSER_SEND);
    expect(composerSendDelivering(awaitingState(1), 1).phase).toBe("awaiting");
    expect(composerSendDelivering(began.state, 2).phase).toBe("preparing");
  });

  test("keeps the created thread as the draft owner for a failed run", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "new", "hello");
    const delivering = composerSendDelivering(began.state, 1);
    expect(composerSendThread(delivering, 1, "thread-new").draftKey).toBe("thread-new");
    expect(composerSendThread(began.state, 1, "thread-new").draftKey).toBe("new");
    expect(composerSendThread(delivering, 9, "thread-new").draftKey).toBe("new");
  });

  test("records the exact delivery only for the current run and keeps it on failure", () => {
    const delivering = deliveringState(1);
    const exact = delivery();
    const recorded = composerSendDelivery(delivering, 1, exact);
    expect(recorded.delivery).toBe(exact);
    expect(composerSendDelivery(recorded, 1, exact)).toBe(recorded);
    expect(composerSendDelivery(delivering, 2, exact).delivery).toBeNull();
    expect(
      composerSendDelivery(beginComposerSend(INITIAL_COMPOSER_SEND, "t", "x").state, 1, exact)
        .delivery,
    ).toBeNull();

    const failure = composerSendFailed(recorded, 1, "Error: native host timed out (submit)");
    expect(failure.painted).toBe(true);
    expect(failure.draft).toEqual({ draftKey: "thread-a", draft: "continue" });
    const failed = failure.state;
    expect(failed).toMatchObject({
      phase: "failed",
      requestId: 1,
      draftKey: "thread-a",
      draft: "continue",
      delivery: exact,
      error: "Error: native host timed out (submit)",
      detached: [],
    });
    expect(composerSendView(failed)).toEqual({
      busy: false,
      sending: false,
      handoffBusy: false,
      handoffPending: false,
      handoff: null,
      error: "Error: native host timed out (submit)",
    });
  });

  test("a failure before the host write keeps no delivery and retries from the composer", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "new", "hello");
    const failure = composerSendFailed(began.state, 1, "Error: tab closed");
    expect(failure.painted).toBe(true);
    expect(failure.draft).toEqual({ draftKey: "new", draft: "hello" });
    const failed = failure.state;
    expect(failed).toMatchObject({
      phase: "failed",
      draftKey: "new",
      draft: "hello",
      delivery: null,
      error: "Error: tab closed",
    });
    const retry = retryComposerSend(failed);
    expect(retry).toEqual({ kind: "send", draft: "hello", state: failed });
    expect(retryComposerSend(began.state)).toBeNull();
    expect(retryComposerSend(INITIAL_COMPOSER_SEND)).toBeNull();
  });

  test("Try again replays the exact failed delivery under a new id", () => {
    const delivering = composerSendDelivery(deliveringState(1), 1, delivery());
    const failed = composerSendFailed(delivering, 1, "Error: native host timed out (submit)")
      .state;
    const retry = retryComposerSend(failed);
    expect(retry).not.toBeNull();
    if (retry === null || retry.kind !== "delivery") throw new Error("expected delivery retry");
    expect(retry.requestId).toBe(2);
    expect(failed.delivery).toEqual(delivery());
    expect(retry.delivery).toEqual(delivery());
    expect(retry.state).toMatchObject({
      phase: "delivering",
      requestId: 2,
      draftKey: "thread-a",
      draft: "continue",
      delivery: failed.delivery,
      error: null,
    });
    expect(isComposerSendCurrent(retry.state, 1)).toBe(false);
    expect(isComposerSendCurrent(retry.state, 2)).toBe(true);

    const failedAgain = composerSendFailed(retry.state, 2, "Error: native host timed out (submit)")
      .state;
    expect(failedAgain.delivery).toEqual(delivery());
    const secondRetry = retryComposerSend(failedAgain);
    if (secondRetry === null || secondRetry.kind !== "delivery") {
      throw new Error("expected a second delivery retry");
    }
    expect(secondRetry.requestId).toBe(3);
    expect(secondRetry.delivery).toEqual(delivery());
  });

  test("a stale reply never settles, fails, or awaits the newer run", () => {
    const delivering = deliveringState(1);
    expect(composerSendDone(delivering, 2)).toBe(delivering);
    const staleFailure = composerSendFailed(delivering, 2, "late");
    expect(staleFailure.state).toBe(delivering);
    expect(staleFailure.draft).toBeNull();
    expect(staleFailure.painted).toBe(false);
    const awaiting = awaitingState(1);
    expect(composerSendAwaiting(awaiting, 2, handoff({ payload: "late" }))).toBe(awaiting);
    const done = composerSendDone(delivering, 1);
    expect(done).toMatchObject({
      phase: "idle",
      requestId: 1,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
    });
    expect(composerSendDone(delivering, 1)).not.toBe(delivering);
    expect(composerSendDone(awaitingState(1), 1).phase).toBe("awaiting");
  });

  test("editing the prompt clears a failed run but never a run in flight", () => {
    const failed = composerSendFailed(deliveringState(1), 1, "Error: native host timed out (submit)")
      .state;
    const cleared = clearComposerSendFailure(failed);
    expect(cleared).toMatchObject({
      phase: "idle",
      requestId: 1,
      draftKey: "",
      draft: "",
      delivery: null,
      error: null,
    });
    const preparing = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "hi").state;
    expect(clearComposerSendFailure(preparing)).toBe(preparing);
    const delivering = deliveringState(1);
    expect(clearComposerSendFailure(delivering)).toBe(delivering);
    expect(clearComposerSendFailure(awaitingState(1)).phase).toBe("awaiting");
  });

  test("Cancel closes only the handoff preview", () => {
    const awaiting = awaitingState(1);
    expect(cancelComposerHandoff(awaiting)).toEqual({
      phase: "idle",
      requestId: 1,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
      detached: [],
    });
    const delivering = deliveringState(1);
    expect(cancelComposerHandoff(delivering)).toBe(delivering);
    expect(cancelComposerHandoff(INITIAL_COMPOSER_SEND)).toBe(INITIAL_COMPOSER_SEND);
  });

  test("a thread switch resets the run and moves the id so a late reply is dropped", () => {
    const delivering = deliveringState(1);
    const reset = resetComposerSend(delivering);
    expect(reset).toEqual({
      phase: "idle",
      requestId: 2,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
      detached: [{ requestId: 1, draftKey: "thread-a", draft: "continue" }],
    });
    expect(isComposerSendCurrent(reset, 1)).toBe(false);
    expect(resetComposerSend(awaitingState(1))).toEqual({
      phase: "idle",
      requestId: 2,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
      detached: [],
    });
    const failed = composerSendFailed(delivering, 1, "error").state;
    expect(resetComposerSend(failed)).toEqual({
      phase: "idle",
      requestId: 2,
      draftKey: "",
      draft: "",
      handoff: null,
      delivery: null,
      error: null,
      detached: [],
    });
    expect(resetComposerSend(INITIAL_COMPOSER_SEND)).toBe(INITIAL_COMPOSER_SEND);
    const next = beginComposerSend(reset, "thread-b", "fresh");
    expect(next.requestId).toBe(3);
  });

  test("a thread switch before the host write parks nothing", () => {
    const preparing = beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "hello").state;
    expect(resetComposerSend(preparing).detached).toEqual([]);
    expect(resetComposerSend(awaitingState(1)).detached).toEqual([]);
    const failed = composerSendFailed(preparing, 1, "Error: tab closed").state;
    expect(resetComposerSend(failed).detached).toEqual([]);
  });

  test("a delivering run that leaves the screen parks its draft for a late failure", () => {
    const delivering = composerSendDelivery(deliveringState(1), 1, delivery());
    const reset = resetComposerSend(delivering);
    expect(reset.detached).toEqual([
      { requestId: 1, draftKey: "thread-a", draft: "continue" },
    ]);
    const late = composerSendFailed(reset, 1, "Error: native host timed out (submit)");
    expect(late.painted).toBe(false);
    expect(late.draft).toEqual({ draftKey: "thread-a", draft: "continue" });
    expect(late.state).toMatchObject({
      phase: "idle",
      error: null,
      detached: [],
    });
    expect(composerSendFailed(late.state, 1, "late again").draft).toBeNull();
  });

  test("a late success forgets the parked draft instead of restoring it", () => {
    const reset = resetComposerSend(deliveringState(1));
    expect(reset.detached).toHaveLength(1);
    const lateDone = composerSendDone(reset, 1);
    expect(lateDone.phase).toBe("idle");
    expect(lateDone.detached).toEqual([]);
    expect(composerSendDone(lateDone, 1)).toBe(lateDone);
  });

  test("a parked draft survives a new run and each late reply settles its own", () => {
    const first = resetComposerSend(deliveringState(1));
    const second = beginComposerSend(first, "thread-b", "fresh");
    expect(second.state.detached).toEqual([
      { requestId: 1, draftKey: "thread-a", draft: "continue" },
    ]);
    expect(second.requestId).toBe(3);
    const secondDelivering = composerSendDelivery(
      composerSendDelivering(second.state, 3),
      3,
      delivery({
        threadId: "thread-b",
        text: "fresh",
        idempotencyKey: "key-2",
        sourceKey: "thread-b",
      }),
    );
    const failed = composerSendFailed(secondDelivering, 3, "Error: native host timed out (submit)");
    expect(failed.painted).toBe(true);
    expect(failed.draft).toEqual({ draftKey: "thread-b", draft: "fresh" });
    expect(failed.state.detached).toEqual([
      { requestId: 1, draftKey: "thread-a", draft: "continue" },
    ]);
    const resetAgain = resetComposerSend(secondDelivering);
    expect(resetAgain.detached.map((entry) => entry.requestId)).toEqual([1, 3]);
    const lateOne = composerSendFailed(resetAgain, 1, "one");
    expect(lateOne.draft).toEqual({ draftKey: "thread-a", draft: "continue" });
    expect(lateOne.state.detached.map((entry) => entry.requestId)).toEqual([3]);
    const lateThree = composerSendFailed(lateOne.state, 3, "three");
    expect(lateThree.draft).toEqual({ draftKey: "thread-b", draft: "fresh" });
    expect(lateThree.state.detached).toEqual([]);
  });

  test("a new send on the same thread supersedes its parked draft", () => {
    const parked = resetComposerSend(deliveringState(1));
    expect(parked.detached).toHaveLength(1);
    const sameThread = beginComposerSend(parked, "thread-a", "again");
    expect(sameThread.requestId).toBe(3);
    expect(sameThread.state.detached).toEqual([]);
    const late = composerSendFailed(sameThread.state, 1, "Error: native host timed out (submit)");
    expect(late.painted).toBe(false);
    expect(late.draft).toBeNull();
    expect(late.state).toBe(sameThread.state);
    const otherThread = beginComposerSend(parked, "thread-b", "fresh");
    expect(otherThread.state.detached).toEqual([
      { requestId: 1, draftKey: "thread-a", draft: "continue" },
    ]);
  });

  test("a New thread send keeps another parked New thread draft", () => {
    const newBegan = beginComposerSend(INITIAL_COMPOSER_SEND, "new", "first");
    const newDelivering = composerSendDelivery(
      composerSendDelivering(newBegan.state, 1),
      1,
      delivery({ threadId: "thread-first", text: "first", sourceKey: "new" }),
    );
    const parked = resetComposerSend(newDelivering);
    expect(parked.detached).toEqual([
      { requestId: 1, draftKey: "new", draft: "first" },
    ]);
    const second = beginComposerSend(parked, "new", "second");
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(3);
    expect(second.state.detached).toEqual([
      { requestId: 1, draftKey: "new", draft: "first" },
    ]);
    // The first run's thread create still renames its own parked draft, and
    // its failure still hands the text back to the thread it created.
    const renamed = composerSendThread(second.state, 1, "thread-first");
    expect(renamed.detached).toEqual([
      { requestId: 1, draftKey: "thread-first", draft: "first" },
    ]);
    const late = composerSendFailed(
      renamed,
      1,
      "Error: native host timed out (submit)",
    );
    expect(late.painted).toBe(false);
    expect(late.draft).toEqual({ draftKey: "thread-first", draft: "first" });
    // A concrete thread send does not touch a parked New thread draft.
    const concrete = beginComposerSend(parked, "thread-a", "again");
    expect(concrete.state.detached).toEqual([
      { requestId: 1, draftKey: "new", draft: "first" },
    ]);
  });

  test("an unsent slot send is a New thread send, not one thread", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "unsent:1", "parked");
    const parked = resetComposerSend(
      composerSendDelivering(began.state, 1),
    );
    expect(parked.detached).toEqual([
      { requestId: 1, draftKey: "unsent:1", draft: "parked" },
    ]);
    // A second send from that same unsent row still creates its own thread,
    // so it leaves the first run's parked draft alone; a concrete thread send
    // still supersedes its own parked draft.
    const again = beginComposerSend(parked, "unsent:1", "edited");
    expect(again.started).toBe(true);
    expect(again.state.detached).toEqual([
      { requestId: 1, draftKey: "unsent:1", draft: "parked" },
    ]);
    // The thread the late create makes still takes the parked draft over, so
    // its late failure hands the text back to that created thread.
    const renamed = composerSendThread(again.state, 1, "thread-created");
    expect(renamed.detached).toEqual([
      { requestId: 1, draftKey: "thread-created", draft: "parked" },
    ]);
    const late = composerSendFailed(
      renamed,
      1,
      "Error: native host timed out (submit)",
    );
    expect(late.painted).toBe(false);
    expect(late.draft).toEqual({ draftKey: "thread-created", draft: "parked" });
  });

  test("editing the prompt closes an awaiting preview and clears a failure", () => {
    const awaiting = awaitingState(1);
    const closed = editComposerSendPrompt(awaiting);
    expect(closed).toMatchObject({
      phase: "idle",
      requestId: 1,
      handoff: null,
      error: null,
    });
    const failed = composerSendFailed(deliveringState(1), 1, "Error: tab closed").state;
    const cleared = editComposerSendPrompt(failed);
    expect(cleared).toMatchObject({ phase: "idle", error: null });
    for (const phase of [
      INITIAL_COMPOSER_SEND,
      beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "continue").state,
      composerSendChecking(beginComposerSend(INITIAL_COMPOSER_SEND, "thread-a", "continue").state, 1),
      deliveringState(1),
    ]) {
      expect(editComposerSendPrompt(phase)).toBe(phase);
    }
  });

  test("a late thread create renames the parked draft to the created thread", () => {
    const began = beginComposerSend(INITIAL_COMPOSER_SEND, "new", "hello");
    const delivering = composerSendDelivery(
      composerSendDelivering(began.state, 1),
      1,
      delivery({ threadId: "thread-created", text: "hello", sourceKey: "new" }),
    );
    const parked = resetComposerSend(delivering);
    expect(parked.detached).toEqual([
      { requestId: 1, draftKey: "new", draft: "hello" },
    ]);
    const renamed = composerSendThread(parked, 1, "thread-created");
    expect(renamed.detached).toEqual([
      { requestId: 1, draftKey: "thread-created", draft: "hello" },
    ]);
    expect(composerSendThread(renamed, 1, "thread-created")).toBe(renamed);
    expect(composerSendThread(parked, 2, "thread-created")).toBe(parked);
    const late = composerSendFailed(
      renamed,
      1,
      "Error: native host timed out (submit)",
    );
    expect(late.painted).toBe(false);
    expect(late.draft).toEqual({ draftKey: "thread-created", draft: "hello" });
    expect(late.state.detached).toEqual([]);
  });

  test("draftOf reads the on-screen run, the failed run, or its parked draft", () => {
    expect(composerSendDraftOf(INITIAL_COMPOSER_SEND, 0)).toBeNull();
    const delivering = deliveringState(1);
    expect(composerSendDraftOf(delivering, 1)).toEqual({
      draftKey: "thread-a",
      draft: "continue",
    });
    expect(composerSendDraftOf(delivering, 2)).toBeNull();
    const parked = resetComposerSend(delivering);
    expect(composerSendDraftOf(parked, 1)).toEqual({
      draftKey: "thread-a",
      draft: "continue",
    });
    expect(composerSendDraftOf(parked, 2)).toBeNull();
    const recorded = composerSendDelivery(delivering, 1, delivery());
    const failed = composerSendFailed(
      recorded,
      1,
      "Error: native host timed out (submit)",
    ).state;
    expect(composerSendDraftOf(failed, 1)).toEqual({
      draftKey: "thread-a",
      draft: "continue",
    });
    const retry = retryComposerSend(failed);
    if (retry === null || retry.kind !== "delivery") {
      throw new Error("expected delivery retry");
    }
    expect(composerSendDraftOf(retry.state, retry.requestId)).toEqual({
      draftKey: "thread-a",
      draft: "continue",
    });
    expect(composerSendDraftOf(retry.state, 1)).toBeNull();
  });

  test("a reply target stays on the delivery through failure and retry", () => {
    const reply = { scope: "thread-a", id: "reply-1", claim: 7 };
    const delivering = composerSendDelivery(
      deliveringState(1),
      1,
      delivery({ reply }),
    );
    const failed = composerSendFailed(
      delivering,
      1,
      "Error: native host timed out (submit)",
    ).state;
    expect(failed.delivery?.reply).toEqual(reply);
    const retry = retryComposerSend(failed);
    if (retry === null || retry.kind !== "delivery") {
      throw new Error("expected delivery retry");
    }
    expect(retry.delivery.reply).toEqual(reply);
  });

  test("a failed run starts fresh from Send while its inline failure is up", () => {
    const failed = composerSendFailed(deliveringState(1), 1, "Error: native host timed out (submit)")
      .state;
    const fresh = beginComposerSend(failed, "thread-a", "different text");
    expect(fresh.started).toBe(true);
    expect(fresh.requestId).toBe(2);
    expect(fresh.state).toMatchObject({
      phase: "preparing",
      requestId: 2,
      draftKey: "thread-a",
      draft: "different text",
      delivery: null,
      error: null,
    });
  });
});
