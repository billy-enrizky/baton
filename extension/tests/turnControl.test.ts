import { describe, expect, it } from "bun:test";
import {
  INITIAL_TURN_CONTROL,
  beginTurnControl,
  isTurnControlCurrent,
  resetTurnControl,
  retryTurnControl,
  turnControlDone,
  turnControlFailed,
  turnControlView,
  type TurnControlPayload,
} from "../src/workspace/turnControl";

const IDLE = {
  busy: false,
  action: null,
  error: null,
  retryPayload: null,
};

const steer = (
  text = "change direction",
  idempotencyKey = "steer-key",
  threadId = "t1",
): TurnControlPayload => ({
  kind: "steer",
  threadId,
  text,
  idempotencyKey,
  reply: null,
});

const interrupt = (
  idempotencyKey = "interrupt-key",
  threadId = "t1",
): TurnControlPayload => ({
  kind: "interrupt",
  threadId,
  idempotencyKey,
});

const retry = (turn = 2, idempotencyKey = "retry-key", threadId = "t1"): TurnControlPayload => ({
  kind: "retry",
  threadId,
  turn,
  idempotencyKey,
});

const permission = (mode: "plan" | "acceptEdits" = "plan", threadId = "t1"): TurnControlPayload => ({
  kind: "permission",
  threadId,
  mode,
});

describe("turn control model", () => {
  it("starts with every control idle and no error", () => {
    expect(turnControlView(INITIAL_TURN_CONTROL, "t1", "steer")).toEqual(IDLE);
    expect(turnControlView(INITIAL_TURN_CONTROL, "t1", "interrupt")).toEqual(IDLE);
    expect(turnControlView(INITIAL_TURN_CONTROL, "t1", "retry")).toEqual(IDLE);
    expect(turnControlView(INITIAL_TURN_CONTROL, "t1", "permission")).toEqual(IDLE);
  });

  it("treats an empty thread id as idle", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    expect(turnControlView(first.state, "", "steer")).toEqual(IDLE);
  });

  it("marks only the clicked control busy with its action", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(turnControlView(first.state, "t1", "steer")).toEqual({
      busy: true,
      action: "steer",
      error: null,
      retryPayload: null,
    });
    expect(turnControlView(first.state, "t1", "interrupt")).toEqual(IDLE);
    expect(turnControlView(first.state, "t1", "retry")).toEqual(IDLE);
    expect(turnControlView(first.state, "t1", "permission")).toEqual(IDLE);
  });

  it("drops a repeat click on the control that is still working", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const again = beginTurnControl(first.state, steer("edited", "other-key"));
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isTurnControlCurrent(again.state, "t1", "steer", first.requestId!)).toBe(true);
  });

  it("lets another control on the same thread start while the first is working", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const second = beginTurnControl(first.state, interrupt());
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(turnControlView(second.state, "t1", "steer").busy).toBe(true);
    expect(turnControlView(second.state, "t1", "interrupt")).toMatchObject({
      busy: true,
      action: "interrupt",
    });
  });

  it("lets the same control on another thread start independently", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer("a", "key-a", "t1"));
    const second = beginTurnControl(first.state, steer("b", "key-b", "t2"));
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(turnControlView(second.state, "t1", "steer").busy).toBe(true);
    expect(turnControlView(second.state, "t2", "steer").busy).toBe(true);
  });

  it("clears only the settled control's spinner", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const second = beginTurnControl(first.state, interrupt());
    const settled = turnControlDone(second.state, "t1", "steer", first.requestId!);
    expect(turnControlView(settled, "t1", "steer").busy).toBe(false);
    expect(turnControlView(settled, "t1", "interrupt").busy).toBe(true);
  });

  it("ignores a stale success for an older request id", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const retried = retryTurnControl(
      turnControlFailed(first.state, "t1", "steer", first.requestId!, "timeout"),
      "t1",
      "steer",
    )!;
    const stale = turnControlDone(
      retried.state,
      "t1",
      "steer",
      first.requestId!,
    );
    expect(stale).toBe(retried.state);
    expect(turnControlView(stale, "t1", "steer").busy).toBe(true);
  });

  it("shows a failure beside the failed control only and keeps its message", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const second = beginTurnControl(first.state, interrupt());
    const failed = turnControlFailed(
      second.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(turnControlView(failed, "t1", "steer")).toMatchObject({
      busy: false,
      action: null,
      error: "Baton Helper is not responding.",
    });
    expect(turnControlView(failed, "t1", "steer").retryPayload).toEqual(steer());
    expect(turnControlView(failed, "t1", "interrupt")).toEqual({
      busy: true,
      action: "interrupt",
      error: null,
      retryPayload: null,
    });
  });

  it("keeps another control's failure when one control starts", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const other = beginTurnControl(failed, interrupt());
    expect(other.started).toBe(true);
    expect(turnControlView(other.state, "t1", "steer").error).toBe(
      "Baton Helper is not responding.",
    );
    expect(turnControlView(other.state, "t1", "interrupt").error).toBeNull();
  });

  it("clears a control's own previous failure when it starts again", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const again = beginTurnControl(failed, steer("second try", "second-key"));
    expect(again.started).toBe(true);
    expect(turnControlView(again.state, "t1", "steer").error).toBeNull();
    expect(again.state.failures).toEqual({});
  });

  it("ignores a stale failure for an older request id", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const done = turnControlDone(first.state, "t1", "steer", first.requestId!);
    const stale = turnControlFailed(
      done,
      "t1",
      "steer",
      first.requestId!,
      "late timeout",
    );
    expect(stale).toBe(done);
    expect(turnControlView(stale, "t1", "steer").error).toBeNull();
  });

  it("ignores a stale failure after Try again has a retry in flight", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryTurnControl(failed, "t1", "steer")!;
    const stale = turnControlFailed(
      retried.state,
      "t1",
      "steer",
      first.requestId!,
      "late timeout",
    );
    expect(stale).toBe(retried.state);
    expect(turnControlView(stale, "t1", "steer")).toEqual({
      busy: true,
      action: "steer",
      error: null,
      retryPayload: null,
    });
  });

  it("records the failed request payload, not a later draft", () => {
    const first = beginTurnControl(
      INITIAL_TURN_CONTROL,
      steer("first text", "first-key"),
    );
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(turnControlView(failed, "t1", "steer").retryPayload).toEqual(
      steer("first text", "first-key"),
    );
  });

  it("replays the exact failed payload on Try again with a new request id", () => {
    const payload = steer("change direction", "fixed-key");
    const first = beginTurnControl(INITIAL_TURN_CONTROL, payload);
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryTurnControl(failed, "t1", "steer")!;
    expect(retried.requestId).toBe(2);
    expect(retried.payload).toBe(payload);
    expect(turnControlView(retried.state, "t1", "steer")).toEqual({
      busy: true,
      action: "steer",
      error: null,
      retryPayload: null,
    });
    expect(isTurnControlCurrent(retried.state, "t1", "steer", retried.requestId)).toBe(
      true,
    );
    expect(isTurnControlCurrent(retried.state, "t1", "steer", first.requestId!)).toBe(
      false,
    );
    expect(retryTurnControl(retried.state, "t1", "steer")).toBeNull();
  });

  it("keeps the reply target in the steer replay payload", () => {
    const payload: TurnControlPayload = {
      kind: "steer",
      threadId: "t1",
      text: "quoted steer",
      idempotencyKey: "reply-key",
      reply: { scope: "t1", id: "m7", claim: 3 },
    };
    const first = beginTurnControl(INITIAL_TURN_CONTROL, payload);
    const failed = turnControlFailed(
      first.state,
      "t1",
      "steer",
      first.requestId!,
      "timeout",
    );
    expect(retryTurnControl(failed, "t1", "steer")!.payload).toEqual(payload);
  });

  it("replays an interrupt with the same idempotency key", () => {
    const payload = interrupt("interrupt-key");
    const first = beginTurnControl(INITIAL_TURN_CONTROL, payload);
    const failed = turnControlFailed(
      first.state,
      "t1",
      "interrupt",
      first.requestId!,
      "timeout",
    );
    const retried = retryTurnControl(failed, "t1", "interrupt")!;
    expect(retried.payload).toEqual(payload);
    expect(retried.requestId).toBe(2);
  });

  it("replays a retry turn with the same turn and idempotency key", () => {
    const payload = retry(3, "retry-key");
    const first = beginTurnControl(INITIAL_TURN_CONTROL, payload);
    const failed = turnControlFailed(
      first.state,
      "t1",
      "retry",
      first.requestId!,
      "timeout",
    );
    const retried = retryTurnControl(failed, "t1", "retry")!;
    expect(retried.payload).toEqual(payload);
    expect(retried.requestId).toBe(2);
  });

  it("replays a permission switch with the same mode", () => {
    const payload = permission("acceptEdits");
    const first = beginTurnControl(INITIAL_TURN_CONTROL, payload);
    const failed = turnControlFailed(
      first.state,
      "t1",
      "permission",
      first.requestId!,
      "timeout",
    );
    const retried = retryTurnControl(failed, "t1", "permission")!;
    expect(retried.payload).toEqual(payload);
    expect(turnControlView(retried.state, "t1", "permission")).toEqual({
      busy: true,
      action: "permission",
      error: null,
      retryPayload: null,
    });
  });

  it("returns null when Try again has nothing failed to replay", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    expect(retryTurnControl(first.state, "t1", "steer")).toBeNull();
    expect(retryTurnControl(INITIAL_TURN_CONTROL, "t1", "interrupt")).toBeNull();
  });

  it("clears pending and failures on a thread switch but keeps seq monotonic", () => {
    const first = beginTurnControl(INITIAL_TURN_CONTROL, steer());
    const second = beginTurnControl(first.state, interrupt());
    const failed = turnControlFailed(
      second.state,
      "t1",
      "steer",
      first.requestId!,
      "timeout",
    );
    const reset = resetTurnControl(failed);
    expect(reset.pending).toEqual({});
    expect(reset.failures).toEqual({});
    expect(reset.seq).toBe(2);
    expect(turnControlView(reset, "t1", "steer")).toEqual(IDLE);
    expect(turnControlView(reset, "t1", "interrupt")).toEqual(IDLE);

    const next = beginTurnControl(reset, steer("new thread question", "new-key", "t2"));
    expect(next.requestId).toBe(3);
    const staleDone = turnControlDone(next.state, "t1", "steer", first.requestId!);
    expect(staleDone).toBe(next.state);
    const staleFailure = turnControlFailed(
      next.state,
      "t1",
      "interrupt",
      second.requestId!,
      "late",
    );
    expect(staleFailure).toBe(next.state);
    expect(turnControlView(staleDone, "t2", "steer")).toEqual({
      busy: true,
      action: "steer",
      error: null,
      retryPayload: null,
    });
    expect(turnControlView(staleFailure, "t2", "steer")).toEqual({
      busy: true,
      action: "steer",
      error: null,
      retryPayload: null,
    });
  });

  it("is a no-op reset when nothing is pending or failed", () => {
    expect(resetTurnControl(INITIAL_TURN_CONTROL)).toBe(INITIAL_TURN_CONTROL);
  });
});
