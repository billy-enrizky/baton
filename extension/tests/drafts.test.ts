import { describe, expect, test } from "bun:test";
import {
  isNewThreadDraftKey,
  isUnsentDraftKey,
  NEW_THREAD_DRAFT_KEY,
  restoreDraftSlot,
} from "../src/workspace/drafts";

describe("draft slots", () => {
  test("New thread draft rows are the composer's own slots", () => {
    expect(isNewThreadDraftKey(NEW_THREAD_DRAFT_KEY)).toBe(true);
    expect(isNewThreadDraftKey("unsent:1")).toBe(true);
    expect(isNewThreadDraftKey("thread-a")).toBe(false);
    expect(isUnsentDraftKey("unsent:2")).toBe(true);
    expect(isUnsentDraftKey(NEW_THREAD_DRAFT_KEY)).toBe(false);
  });

  test("restores a failed send into its empty slot", () => {
    expect(restoreDraftSlot({}, "thread-a", "first try")).toEqual({
      "thread-a": "first try",
    });
    expect(restoreDraftSlot({}, "unsent:1", "first try")).toEqual({
      "unsent:1": "first try",
    });
  });

  test("leaves a slot that already holds the same text alone", () => {
    const current = { new: "new thread prompt" };
    expect(restoreDraftSlot(current, "new", "new thread prompt")).toBe(current);
    const parked = { new: "newer", "unsent:1": "parked prompt" };
    expect(restoreDraftSlot(parked, "unsent:1", "parked prompt")).toBe(parked);
  });

  test("a newer thread draft wins over the failed text", () => {
    const current = { "thread-a": "newer thread draft" };
    expect(restoreDraftSlot(current, "thread-a", "failed prompt")).toBe(current);
  });

  test("a failed thread send never parks in an unsent row", () => {
    const current = { "thread-a": "newer thread draft", new: "newer new draft" };
    expect(restoreDraftSlot(current, "thread-a", "failed prompt")).toBe(current);
  });

  test("a newer New thread draft keeps the failed text in its own unsent row", () => {
    const current = { new: "newer new draft", "thread-a": "other draft" };
    expect(restoreDraftSlot(current, "new", "parked new send")).toEqual({
      new: "newer new draft",
      "thread-a": "other draft",
      "unsent:1": "parked new send",
    });
  });

  test("keeps parking past an occupied unsent row", () => {
    const current = { new: "newer new draft", "unsent:1": "already parked" };
    expect(restoreDraftSlot(current, "new", "parked again")).toEqual({
      new: "newer new draft",
      "unsent:1": "already parked",
      "unsent:2": "parked again",
    });
  });

  test("a failed opened unsent row keeps its newer text and parks the failed text", () => {
    const current = { new: "newer new draft", "unsent:1": "edited in the row" };
    expect(restoreDraftSlot(current, "unsent:1", "failed send")).toEqual({
      new: "newer new draft",
      "unsent:1": "edited in the row",
      "unsent:2": "failed send",
    });
  });

  test("restores into a slot that only held whitespace", () => {
    expect(restoreDraftSlot({ new: "   " }, "new", "failed prompt")).toEqual({
      new: "failed prompt",
    });
  });
});
