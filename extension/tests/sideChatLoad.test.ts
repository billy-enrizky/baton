import { describe, expect, it } from "bun:test";
import {
  INITIAL_SIDE_CHAT,
  beginSideChatOpen,
  closeSideChat,
  isSideChatCurrent,
  sideChatFailed,
  sideChatLoaded,
  sideChatThreadDeleted,
  sideChatView,
  type SideChatState,
} from "../src/workspace/sideChatLoad";

function open(state: SideChatState, threadId: string) {
  return beginSideChatOpen(state, threadId);
}

describe("side chat load model", () => {
  it("starts closed with no spinner and no error", () => {
    expect(sideChatView(INITIAL_SIDE_CHAT)).toEqual({
      open: false,
      busy: false,
      ready: false,
      error: null,
      threadId: null,
    });
  });

  it("opens a side chat into a loading state with a spinner", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    expect(begin.requestId).toBe(1);
    expect(begin.state).toMatchObject({
      phase: "loading",
      seq: 1,
      threadId: "a",
      error: null,
    });
    expect(sideChatView(begin.state)).toEqual({
      open: true,
      busy: true,
      ready: false,
      error: null,
      threadId: "a",
    });
    expect(isSideChatCurrent(begin.state, begin.requestId)).toBe(true);
  });

  it("settles ready when the newest messages reply lands", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    const state = sideChatLoaded(begin.state, begin.requestId);
    expect(state.phase).toBe("ready");
    expect(sideChatView(state)).toEqual({
      open: true,
      busy: false,
      ready: true,
      error: null,
      threadId: "a",
    });
    expect(isSideChatCurrent(state, begin.requestId)).toBe(false);
    expect(sideChatLoaded(state, begin.requestId)).toBe(state);
  });

  it("drops a late reply from the side chat that was just replaced", () => {
    const first = open(INITIAL_SIDE_CHAT, "a");
    const second = open(first.state, "b");
    expect(isSideChatCurrent(second.state, first.requestId)).toBe(false);
    expect(sideChatLoaded(second.state, first.requestId)).toBe(second.state);
    expect(sideChatView(second.state)).toMatchObject({
      busy: true,
      threadId: "b",
    });
    const ready = sideChatLoaded(second.state, second.requestId);
    expect(sideChatView(ready)).toMatchObject({
      ready: true,
      busy: false,
      threadId: "b",
    });
  });

  it("drops a stale failure so it never clears the newer spinner", () => {
    const first = open(INITIAL_SIDE_CHAT, "a");
    const second = open(first.state, "b");
    expect(sideChatFailed(second.state, first.requestId, "old failure")).toBe(
      second.state,
    );
    expect(sideChatView(second.state)).toMatchObject({
      busy: true,
      error: null,
      threadId: "b",
    });
  });

  it("shows a failure for the newest request and clears the spinner", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    const failed = sideChatFailed(begin.state, begin.requestId, "host failure");
    expect(failed).toMatchObject({
      phase: "error",
      threadId: "a",
      error: "host failure",
    });
    expect(sideChatView(failed)).toEqual({
      open: true,
      busy: false,
      ready: false,
      error: "host failure",
      threadId: "a",
    });
    expect(sideChatLoaded(failed, begin.requestId)).toBe(failed);
  });

  it("clears the failure and reloads on retry", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    const failed = sideChatFailed(begin.state, begin.requestId, "host failure");
    const retry = open(failed, "a");
    expect(retry.state).toMatchObject({
      phase: "loading",
      threadId: "a",
      error: null,
    });
    expect(retry.requestId).toBe(2);
    expect(sideChatFailed(failed, begin.requestId, "late failure")).toBe(failed);
  });

  it("supersedes the same side chat when Side is clicked again", () => {
    const ready = sideChatLoaded(
      open(INITIAL_SIDE_CHAT, "a").state,
      1,
    );
    const again = open(ready, "a");
    expect(again.requestId).toBe(2);
    expect(sideChatView(again.state)).toMatchObject({
      busy: true,
      ready: false,
    });
    expect(sideChatLoaded(again.state, 1)).toBe(again.state);
  });

  it("closes and drops any reply still in flight", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    const closed = closeSideChat(begin.state);
    expect(closed).toMatchObject({
      phase: "closed",
      threadId: null,
      error: null,
      seq: 2,
    });
    expect(sideChatView(closed)).toMatchObject({
      open: false,
      busy: false,
      error: null,
    });
    expect(isSideChatCurrent(closed, begin.requestId)).toBe(false);
    expect(sideChatLoaded(closed, begin.requestId)).toBe(closed);
    expect(sideChatFailed(closed, begin.requestId, "late")).toBe(closed);
  });

  it("does not churn the state when closing an already closed chat", () => {
    expect(closeSideChat(INITIAL_SIDE_CHAT)).toBe(INITIAL_SIDE_CHAT);
  });

  it("closes only when the deleted thread is the open side chat", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    expect(sideChatThreadDeleted(begin.state, "b")).toBe(begin.state);
    const deleted = sideChatThreadDeleted(begin.state, "a");
    expect(sideChatView(deleted)).toMatchObject({ open: false, busy: false });
    expect(sideChatLoaded(deleted, begin.requestId)).toBe(deleted);
  });

  it("reopens after a close with a fresh loading line", () => {
    const begin = open(INITIAL_SIDE_CHAT, "a");
    const closed = closeSideChat(begin.state);
    const reopened = open(closed, "b");
    expect(reopened.requestId).toBe(3);
    expect(sideChatView(reopened.state)).toMatchObject({
      open: true,
      busy: true,
      threadId: "b",
    });
  });
});
