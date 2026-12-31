import { describe, expect, it } from "bun:test";
import {
  INITIAL_TRANSCRIPT_LOAD,
  beginTranscriptOpen,
  beginTranscriptResolve,
  isTranscriptOpenCurrent,
  resetTranscriptLoad,
  transcriptLoadFailed,
  transcriptLoadView,
  transcriptLoaded,
  transcriptResolveFailed,
  type TranscriptLoadState,
} from "../src/workspace/transcriptLoad";

function open(state: TranscriptLoadState, threadId: string) {
  return beginTranscriptOpen(state, threadId);
}

describe("transcript load model", () => {
  it("starts idle with no spinner and no pending open", () => {
    expect(transcriptLoadView(INITIAL_TRANSCRIPT_LOAD)).toEqual({
      opening: false,
      loading: false,
      busy: false,
      pendingId: null,
    });
  });

  it("opens a known thread into a loading transcript", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    expect(begin.requestId).toBe(1);
    expect(begin.state).toMatchObject({
      phase: "loading",
      resume: "loading",
      threadId: "a",
      pendingId: null,
      seq: 1,
    });
    expect(transcriptLoadView(begin.state)).toEqual({
      opening: false,
      loading: true,
      busy: true,
      pendingId: null,
    });
    expect(isTranscriptOpenCurrent(begin.state, begin.requestId)).toBe(true);
  });

  it("settles ready on the first messages reply for the open thread", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const state = transcriptLoaded(begin.state, "a");
    expect(state.phase).toBe("ready");
    expect(state.resume).toBe("ready");
    expect(transcriptLoadView(state)).toMatchObject({ loading: false, busy: false });
    expect(transcriptLoaded(state, "a")).toBe(state);
    expect(isTranscriptOpenCurrent(state, begin.requestId)).toBe(false);
  });

  it("drops a messages reply for another thread", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    expect(transcriptLoaded(begin.state, "b")).toBe(begin.state);
  });

  it("drops a late messages reply from the thread that was just left", () => {
    const first = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const second = open(first.state, "b");
    expect(second.state.threadId).toBe("b");
    expect(transcriptLoaded(second.state, "a")).toBe(second.state);
    const ready = transcriptLoaded(second.state, "b");
    expect(ready.phase).toBe("ready");
    expect(ready.threadId).toBe("b");
  });

  it("does not let a late reply revive loading after a failure", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const failed = transcriptLoadFailed(begin.state, "a");
    expect(failed.phase).toBe("error");
    expect(transcriptLoadView(failed)).toMatchObject({ loading: false, busy: false });
    expect(transcriptLoaded(failed, "a")).toBe(failed);
  });

  it("clears the loading line when the messages read is rejected by the host", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const failed = transcriptLoadFailed(begin.state, "a");
    expect(failed).toMatchObject({ phase: "error", resume: "error", threadId: "a" });
    expect(transcriptLoadFailed(begin.state, "b")).toBe(begin.state);
  });

  it("resolves a history thread behind a pending line and keeps the old transcript", () => {
    const ready = transcriptLoaded(open(INITIAL_TRANSCRIPT_LOAD, "a").state, "a");
    const begin = beginTranscriptResolve(ready, "b");
    expect(begin.requestId).toBe(2);
    expect(begin.state).toMatchObject({
      phase: "opening",
      resume: "ready",
      threadId: "a",
      pendingId: "b",
      seq: 2,
    });
    expect(transcriptLoadView(begin.state)).toEqual({
      opening: true,
      loading: false,
      busy: true,
      pendingId: "b",
    });
  });

  it("returns to the previous phase when the newest resolve fails", () => {
    const ready = transcriptLoaded(open(INITIAL_TRANSCRIPT_LOAD, "a").state, "a");
    const begin = beginTranscriptResolve(ready, "b");
    const failed = transcriptResolveFailed(begin.state, begin.requestId);
    expect(failed).toMatchObject({
      phase: "ready",
      resume: "ready",
      threadId: "a",
      pendingId: null,
    });
    expect(transcriptLoadView(failed)).toMatchObject({ opening: false, busy: false });
  });

  it("returns to idle when the first resolve fails without a transcript", () => {
    const begin = beginTranscriptResolve(INITIAL_TRANSCRIPT_LOAD, "b");
    const failed = transcriptResolveFailed(begin.state, begin.requestId);
    expect(failed).toMatchObject({
      phase: "idle",
      resume: "idle",
      threadId: null,
      pendingId: null,
    });
  });

  it("ignores a stale resolve failure that no longer owns the pending line", () => {
    const first = beginTranscriptResolve(INITIAL_TRANSCRIPT_LOAD, "b");
    const second = beginTranscriptResolve(first.state, "c");
    expect(second.state.pendingId).toBe("c");
    expect(second.state.resume).toBe("idle");
    expect(transcriptResolveFailed(second.state, first.requestId)).toBe(second.state);
    expect(transcriptResolveFailed(second.state, second.requestId)).toMatchObject({
      phase: "idle",
      pendingId: null,
    });
  });

  it("supersedes a pending resolve with a direct open, so its late reply loses", () => {
    const resolve = beginTranscriptResolve(INITIAL_TRANSCRIPT_LOAD, "b");
    const direct = open(resolve.state, "a");
    expect(direct.state).toMatchObject({
      phase: "loading",
      threadId: "a",
      pendingId: null,
    });
    expect(isTranscriptOpenCurrent(direct.state, resolve.requestId)).toBe(false);
    expect(transcriptResolveFailed(direct.state, resolve.requestId)).toBe(direct.state);
    expect(transcriptLoaded(direct.state, "b")).toBe(direct.state);
  });

  it("supersedes a second resolve with the newer pending id", () => {
    const first = beginTranscriptResolve(INITIAL_TRANSCRIPT_LOAD, "b");
    const second = beginTranscriptResolve(first.state, "c");
    expect(second.state.pendingId).toBe("c");
    expect(isTranscriptOpenCurrent(second.state, first.requestId)).toBe(false);
    expect(isTranscriptOpenCurrent(second.state, second.requestId)).toBe(true);
  });

  it("settles the transcript underneath a pending resolve", () => {
    const loading = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const resolve = beginTranscriptResolve(loading.state, "b");
    expect(resolve.state.resume).toBe("loading");
    const settled = transcriptLoaded(resolve.state, "a");
    expect(settled.phase).toBe("opening");
    expect(settled.resume).toBe("ready");
    expect(settled.pendingId).toBe("b");
    const failed = transcriptResolveFailed(settled, resolve.requestId);
    expect(failed).toMatchObject({ phase: "ready", pendingId: null });
  });

  it("fails the transcript underneath a pending resolve", () => {
    const loading = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const resolve = beginTranscriptResolve(loading.state, "b");
    const failed = transcriptLoadFailed(resolve.state, "a");
    expect(failed.phase).toBe("opening");
    expect(failed.resume).toBe("error");
    expect(transcriptResolveFailed(failed, resolve.requestId)).toMatchObject({
      phase: "error",
      pendingId: null,
    });
  });

  it("resets to idle and drops every in-flight reply", () => {
    const begin = open(INITIAL_TRANSCRIPT_LOAD, "a");
    const reset = resetTranscriptLoad(begin.state);
    expect(reset).toMatchObject({
      phase: "idle",
      resume: "idle",
      threadId: null,
      pendingId: null,
      seq: 2,
    });
    expect(isTranscriptOpenCurrent(reset, begin.requestId)).toBe(false);
    expect(transcriptLoaded(reset, "a")).toBe(reset);
    expect(resetTranscriptLoad(INITIAL_TRANSCRIPT_LOAD)).toBe(INITIAL_TRANSCRIPT_LOAD);
  });

  it("reopens the same thread with a fresh loading line", () => {
    const ready = transcriptLoaded(open(INITIAL_TRANSCRIPT_LOAD, "a").state, "a");
    const again = open(ready, "a");
    expect(again.state.phase).toBe("loading");
    expect(again.state.seq).toBe(2);
    expect(transcriptLoadView(again.state).busy).toBe(true);
  });
});
