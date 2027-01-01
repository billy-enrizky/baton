import { describe, expect, it } from "bun:test";
import {
  INITIAL_ATTACHMENT_STAGE,
  attachmentStageDone,
  attachmentStageFailed,
  attachmentStageScope,
  attachmentStageView,
  beginAttachmentStage,
  isAttachmentStageCurrent,
  resetAttachmentStage,
  type AttachmentStageState,
} from "../src/workspace/attachmentStage";

describe("attachment stage model", () => {
  it("starts idle with no spinner, error, or scope", () => {
    expect(attachmentStageView(INITIAL_ATTACHMENT_STAGE)).toEqual({
      busy: false,
      error: null,
      scope: null,
    });
  });

  it("scopes a batch to the open thread, else the project draft", () => {
    expect(attachmentStageScope("t1", "/work/a")).toBe("thread:t1");
    expect(attachmentStageScope(null, "/work/a")).toBe("cwd:/work/a");
    expect(attachmentStageScope(undefined, "  /work/a  ")).toBe("cwd:/work/a");
    expect(attachmentStageScope(null, "   ")).toBe("draft");
    expect(attachmentStageScope("  ", "/work/a")).toBe("cwd:/work/a");
  });

  it("starts one batch for a scope and clears the previous failure", () => {
    const failed = attachmentStageFailed(
      beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1").state,
      1,
      "timeout",
    );
    expect(attachmentStageView(failed).error).toBe("timeout");
    const retry = beginAttachmentStage(failed, "thread:t1");
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(attachmentStageView(retry.state)).toEqual({
      busy: true,
      error: null,
      scope: null,
    });
    expect(retry.state.pending).toEqual({ requestId: 2, scope: "thread:t1" });
  });

  it("drops a repeat pick or drop while a batch is in flight", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1");
    const repeat = beginAttachmentStage(first.state, "thread:t2");
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(first.state.pending?.scope).toBe("thread:t1");
  });

  it("settles only the newest batch id", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1");
    const staleDone = attachmentStageDone(first.state, first.requestId! + 1);
    expect(staleDone).toBe(first.state);
    const staleFailed = attachmentStageFailed(
      first.state,
      first.requestId! + 1,
      "nope",
    );
    expect(staleFailed).toBe(first.state);
    expect(isAttachmentStageCurrent(first.state, first.requestId!)).toBe(true);
    const done = attachmentStageDone(first.state, first.requestId!);
    expect(attachmentStageView(done)).toEqual({
      busy: false,
      error: null,
      scope: null,
    });
    expect(isAttachmentStageCurrent(done, first.requestId!)).toBe(false);
  });

  it("keeps the failed scope for Try again and ignores a stale failure", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "cwd:/work/a");
    const failed = attachmentStageFailed(
      first.state,
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(attachmentStageView(failed)).toEqual({
      busy: false,
      error: "Baton Helper is not responding.",
      scope: "cwd:/work/a",
    });
    expect(attachmentStageFailed(failed, first.requestId!, "late")).toBe(failed);
    expect(attachmentStageDone(failed, first.requestId!)).toBe(failed);
  });

  it("clears pending and failure on a thread switch or send without rewinding seq", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1");
    const reset = resetAttachmentStage(first.state);
    expect(attachmentStageView(reset)).toEqual({
      busy: false,
      error: null,
      scope: null,
    });
    expect(reset.seq).toBe(1);
    expect(isAttachmentStageCurrent(reset, first.requestId!)).toBe(false);
    const next = beginAttachmentStage(reset, "thread:t2");
    expect(next.requestId).toBe(2);
    expect(next.state.pending).toEqual({ requestId: 2, scope: "thread:t2" });
    const afterDone = attachmentStageDone(
      attachmentStageDone(first.state, first.requestId!),
      first.requestId!,
    );
    const failed = attachmentStageFailed(next.state, 1, "stale old reply");
    expect(failed).toBe(next.state);
    expect(afterDone.pending).toBeNull();
  });

  it("clears a failure on a thread switch or send", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1");
    const failed = attachmentStageFailed(first.state, first.requestId!, "timeout");
    expect(resetAttachmentStage(failed).failure).toBeNull();
  });

  it("keeps the request id counter monotonic across repeated resets", () => {
    let state: AttachmentStageState = INITIAL_ATTACHMENT_STAGE;
    for (let index = 0; index < 4; index += 1) {
      const begun = beginAttachmentStage(state, `thread:t${index}`);
      expect(begun.requestId).toBe(index + 1);
      state = resetAttachmentStage(begun.state);
    }
    expect(state.seq).toBe(4);
    expect(attachmentStageView(state).busy).toBe(false);
  });

  it("never leaves a stale batch current after reset", () => {
    const first = beginAttachmentStage(INITIAL_ATTACHMENT_STAGE, "thread:t1");
    const reset = resetAttachmentStage(first.state);
    expect(attachmentStageDone(reset, first.requestId!)).toBe(reset);
    expect(attachmentStageFailed(reset, first.requestId!, "x")).toBe(reset);
    expect(attachmentStageView(reset)).toEqual({
      busy: false,
      error: null,
      scope: null,
    });
  });
});
