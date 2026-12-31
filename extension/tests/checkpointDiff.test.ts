import { describe, expect, it } from "bun:test";
import type { CheckpointDiff } from "../src/workspace/catalog";
import {
  INITIAL_CHECKPOINT_DIFF,
  beginCheckpointDiff,
  checkpointDiffDone,
  checkpointDiffFailed,
  checkpointDiffRow,
  clearCheckpointDiffTransportErrors,
  isCheckpointDiffCurrent,
  resetCheckpointDiff,
  type CheckpointDiffState,
} from "../src/workspace/checkpointDiff";

const IDLE = { busy: false, diff: null, failure: null };

function diffFor(turn: number, text: string): CheckpointDiff {
  return {
    thread_id: "thread-1",
    turn,
    git_ref: `refs/baton/checkpoints/thread-1/${turn}`,
    diff: text,
    truncated: false,
  };
}

function started(state: CheckpointDiffState, turn: number) {
  const begin = beginCheckpointDiff(state, turn);
  expect(begin.started).toBe(true);
  return { state: begin.state, requestId: begin.requestId as number };
}

describe("checkpoint diff model", () => {
  it("starts with every checkpoint idle", () => {
    expect(checkpointDiffRow(INITIAL_CHECKPOINT_DIFF, 1)).toEqual(IDLE);
    expect(checkpointDiffRow(INITIAL_CHECKPOINT_DIFF, 2)).toEqual(IDLE);
  });

  it("starts a diff request for one checkpoint only", () => {
    const { state, requestId } = started(INITIAL_CHECKPOINT_DIFF, 1);
    expect(requestId).toBe(1);
    expect(checkpointDiffRow(state, 1).busy).toBe(true);
    expect(checkpointDiffRow(state, 2).busy).toBe(false);
    expect(state.pending["turn:1"]?.turn).toBe(1);
  });

  it("drops a repeat click on the checkpoint that is already loading", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const repeat = beginCheckpointDiff(first.state, 1);
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(isCheckpointDiffCurrent(first.state, 1, first.requestId)).toBe(true);
  });

  it("lets another checkpoint load while the first one is loading", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const second = started(first.state, 2);
    expect(second.requestId).not.toBe(first.requestId);
    expect(checkpointDiffRow(second.state, 1).busy).toBe(true);
    expect(checkpointDiffRow(second.state, 2).busy).toBe(true);
  });

  it("done clears that checkpoint's spinner and stores its diff only", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const second = started(first.state, 2);
    const done = checkpointDiffDone(second.state, 1, first.requestId, diffFor(1, "+a"));
    expect(checkpointDiffRow(done, 1)).toEqual({
      busy: false,
      diff: diffFor(1, "+a"),
      failure: null,
    });
    expect(checkpointDiffRow(done, 2)).toEqual({ busy: true, diff: null, failure: null });
  });

  it("done with a stale request id changes nothing", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    expect(
      checkpointDiffDone(first.state, 1, first.requestId + 1, diffFor(1, "+a")),
    ).toBe(first.state);
  });

  it("fail clears that checkpoint's spinner and shows the error on that turn only", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const second = started(first.state, 2);
    const failed = checkpointDiffFailed(second.state, 1, first.requestId, "Error: nope");
    expect(checkpointDiffRow(failed, 1)).toEqual({
      busy: false,
      diff: null,
      failure: { turn: 1, message: "Error: nope" },
    });
    expect(checkpointDiffRow(failed, 2)).toEqual({ busy: true, diff: null, failure: null });
  });

  it("fail with a stale request id changes nothing", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    expect(checkpointDiffFailed(first.state, 1, first.requestId + 1, "Error: nope")).toBe(
      first.state,
    );
  });

  it("a failed reload keeps the diff that was already loaded", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const loaded = checkpointDiffDone(first.state, 1, first.requestId, diffFor(1, "+a"));
    const reload = started(loaded, 1);
    const failed = checkpointDiffFailed(reload.state, 1, reload.requestId, "Error: nope");
    expect(checkpointDiffRow(failed, 1)).toEqual({
      busy: false,
      diff: diffFor(1, "+a"),
      failure: { turn: 1, message: "Error: nope" },
    });
  });

  it("retrying after a failure clears that checkpoint's own error", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const failed = checkpointDiffFailed(first.state, 1, first.requestId, "Error: nope");
    const retry = started(failed, 1);
    expect(checkpointDiffRow(retry.state, 1)).toEqual({
      busy: true,
      diff: null,
      failure: null,
    });
  });

  it("starting one checkpoint keeps the other checkpoint's failure", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const failed = checkpointDiffFailed(first.state, 1, first.requestId, "Error: nope");
    const second = started(failed, 2);
    expect(checkpointDiffRow(second.state, 1).failure).toEqual({
      turn: 1,
      message: "Error: nope",
    });
    expect(checkpointDiffRow(second.state, 2).busy).toBe(true);
  });

  it("a reload replaces the diff with the newest reply", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const loaded = checkpointDiffDone(first.state, 1, first.requestId, diffFor(1, "+a"));
    const reload = started(loaded, 1);
    expect(checkpointDiffRow(reload.state, 1).diff).toEqual(diffFor(1, "+a"));
    const replaced = checkpointDiffDone(
      reload.state,
      1,
      reload.requestId,
      diffFor(1, "+b"),
    );
    expect(checkpointDiffRow(replaced, 1).diff).toEqual(diffFor(1, "+b"));
  });

  it("reset clears every request, diff, and failure but keeps the request id counter", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const second = started(first.state, 2);
    const loaded = checkpointDiffDone(second.state, 1, first.requestId, diffFor(1, "+a"));
    const failed = checkpointDiffFailed(loaded, 2, second.requestId, "Error: nope");
    const reset = resetCheckpointDiff(failed);
    expect(reset.seq).toBe(second.requestId);
    expect(checkpointDiffRow(reset, 1)).toEqual(IDLE);
    expect(checkpointDiffRow(reset, 2)).toEqual(IDLE);
  });

  it("a reply from before a reset never matches a request that starts after it", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const reset = resetCheckpointDiff(first.state);
    expect(isCheckpointDiffCurrent(reset, 1, first.requestId)).toBe(false);
    const next = started(reset, 1);
    expect(next.requestId).toBeGreaterThan(first.requestId);
    expect(isCheckpointDiffCurrent(next.state, 1, first.requestId)).toBe(false);
  });

  it("clears transport failures once the host answers again, keeping real errors", () => {
    const first = started(INITIAL_CHECKPOINT_DIFF, 1);
    const failed = checkpointDiffFailed(
      first.state,
      1,
      first.requestId,
      "Error: native host timed out (checkpoint-diff)",
    );
    const second = started(failed, 2);
    const other = checkpointDiffFailed(second.state, 2, second.requestId, "no checkpoint");
    const cleared = clearCheckpointDiffTransportErrors(other, (message) =>
      message.includes("timed out"),
    );
    expect(checkpointDiffRow(cleared, 1).failure).toBeNull();
    expect(checkpointDiffRow(cleared, 2).failure).toEqual({
      turn: 2,
      message: "no checkpoint",
    });
  });
});
