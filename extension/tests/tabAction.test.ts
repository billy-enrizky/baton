import { describe, expect, it } from "bun:test";
import type { TabInfo } from "../src/workspace/browser";
import {
  INITIAL_TAB_ACTION,
  activityTabKey,
  beginTabAction,
  clearTabActionFailure,
  isTabActionCurrent,
  messageUrlKey,
  resetTabActions,
  retryTabAction,
  revokeOriginKey,
  tabActionDone,
  tabActionFailed,
  tabActionKey,
  tabActionView,
  tabRowKey,
  type TabActionPayload,
} from "../src/workspace/tabAction";

const IDLE = {
  busy: false,
  action: null,
  error: null,
  payload: null,
};

function tab(id: number, title = `Tab ${id}`): TabInfo {
  return {
    id,
    windowId: 1,
    title,
    url: `https://example.com/${id}`,
    active: false,
    pinned: false,
    muted: false,
    discarded: false,
    incognito: false,
    groupId: -1,
    index: id,
  };
}

const newTab = (): TabActionPayload => ({ kind: "new-tab" });
const openUrl = (url = "https://example.com"): TabActionPayload => ({
  kind: "open-url",
  url,
});
const rename = (id: number, name: string): TabActionPayload => ({
  kind: "rename",
  tab: tab(id),
  name,
});
const revoke = (origin = "https://example.com"): TabActionPayload => ({
  kind: "revoke",
  origin,
});

describe("tab action model", () => {
  it("starts idle for page, row, origin, and activity keys", () => {
    expect(tabActionView(INITIAL_TAB_ACTION, "new-tab")).toEqual(IDLE);
    expect(tabActionView(INITIAL_TAB_ACTION, tabRowKey(7))).toEqual(IDLE);
    expect(tabActionView(INITIAL_TAB_ACTION, revokeOriginKey("https://a.test"))).toEqual(
      IDLE,
    );
    expect(tabActionView(INITIAL_TAB_ACTION, activityTabKey(9))).toEqual(IDLE);
  });

  it("keys every row action on its tab, revoke per origin, and page actions by kind", () => {
    expect(tabActionKey(rename(4, "Notes"))).toBe("tab:4");
    expect(tabActionKey({ kind: "focus", tab: tab(4) })).toBe("tab:4");
    expect(tabActionKey({ kind: "close", tab: tab(4) })).toBe("tab:4");
    expect(tabActionKey(revoke("https://a.test"))).toBe("revoke:https://a.test");
    expect(
      tabActionKey({
        kind: "switch-activity",
        tabId: 9,
        windowId: 1,
        title: "Fixture",
        url: "https://a.test/9",
      }),
    ).toBe("activity:9");
    expect(tabActionKey(newTab())).toBe("new-tab");
    expect(tabActionKey(openUrl())).toBe("open-url");
    expect(tabActionKey({ kind: "read-tabs" })).toBe("read-tabs");
    expect(
      tabActionKey({
        kind: "message-open-url",
        messageId: 5,
        url: "https://a.test/docs",
      }),
    ).toBe(messageUrlKey(5, "https://a.test/docs"));
    expect(
      tabActionKey({
        kind: "message-open-url",
        messageId: 5,
        url: "https://a.test/other",
      }),
    ).not.toBe(
      tabActionKey({
        kind: "message-open-url",
        messageId: 5,
        url: "https://a.test/docs",
      }),
    );
    expect(
      tabActionKey({
        kind: "message-open-url",
        messageId: 6,
        url: "https://a.test/docs",
      }),
    ).not.toBe(messageUrlKey(5, "https://a.test/docs"));
  });

  it("marks only the clicked key busy", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(tabActionView(first.state, "new-tab")).toEqual({
      busy: true,
      action: "new-tab",
      error: null,
      payload: null,
    });
    expect(tabActionView(first.state, "open-url")).toEqual(IDLE);
    expect(tabActionView(first.state, tabRowKey(1))).toEqual(IDLE);
  });

  it("drops a repeat click on the key that is still working", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    const again = beginTabAction(first.state, newTab());
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isTabActionCurrent(again.state, "new-tab", first.requestId!)).toBe(true);
  });

  it("drops another row action on the same tab while one is working", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, rename(3, "One"));
    const second = beginTabAction(first.state, { kind: "close", tab: tab(3) });
    expect(second.started).toBe(false);
    expect(tabActionView(second.state, tabRowKey(3)).action).toBe("rename");
  });

  it("lets another tab, origin, or page action start while the first works", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, rename(3, "One"));
    const second = beginTabAction(first.state, rename(4, "Two"));
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    const third = beginTabAction(second.state, revoke("https://a.test"));
    expect(third.started).toBe(true);
    expect(third.requestId).toBe(3);
    const fourth = beginTabAction(third.state, openUrl());
    expect(fourth.started).toBe(true);
    expect(tabActionView(fourth.state, tabRowKey(3)).busy).toBe(true);
    expect(tabActionView(fourth.state, tabRowKey(4)).busy).toBe(true);
    expect(tabActionView(fourth.state, revokeOriginKey("https://a.test")).busy).toBe(
      true,
    );
    expect(tabActionView(fourth.state, "open-url").busy).toBe(true);
    expect(tabActionView(fourth.state, "new-tab")).toEqual(IDLE);
  });

  it("clears only the settled key's spinner", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, rename(3, "One"));
    const second = beginTabAction(first.state, rename(4, "Two"));
    const settled = tabActionDone(second.state, tabRowKey(3), first.requestId!);
    expect(tabActionView(settled, tabRowKey(3)).busy).toBe(false);
    expect(tabActionView(settled, tabRowKey(4)).busy).toBe(true);
  });

  it("ignores a stale success for an older request id", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    const failed = tabActionFailed(
      first.state,
      "new-tab",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryTabAction(failed, "new-tab")!;
    const stale = tabActionDone(retried.state, "new-tab", first.requestId!);
    expect(stale).toBe(retried.state);
    expect(tabActionView(stale, "new-tab").busy).toBe(true);
  });

  it("ignores a stale failure for an older request id", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    const failed = tabActionFailed(
      first.state,
      "new-tab",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryTabAction(failed, "new-tab")!;
    const stale = tabActionFailed(
      retried.state,
      "new-tab",
      first.requestId!,
      "old failure",
    );
    expect(stale).toBe(retried.state);
    expect(tabActionView(stale, "new-tab").error).toBeNull();
  });

  it("a failure clears that key's spinner and keeps the exact payload", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, rename(3, "Old name"));
    const failed = tabActionFailed(
      first.state,
      tabRowKey(3),
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const view = tabActionView(failed, tabRowKey(3));
    expect(view.busy).toBe(false);
    expect(view.error).toBe("Baton Helper is not responding.");
    expect(view.payload).toEqual(rename(3, "Old name"));
    expect(tabActionView(failed, tabRowKey(4))).toEqual(IDLE);
  });

  it("a failure on one tab leaves another tab's spinner and failure alone", () => {
    const a = beginTabAction(INITIAL_TAB_ACTION, rename(3, "A"));
    const b = beginTabAction(a.state, rename(4, "B"));
    const failedA = tabActionFailed(
      b.state,
      tabRowKey(3),
      a.requestId!,
      "first failed",
    );
    const failedB = tabActionFailed(
      failedA,
      tabRowKey(4),
      b.requestId!,
      "second failed",
    );
    expect(tabActionView(failedB, tabRowKey(3)).error).toBe("first failed");
    expect(tabActionView(failedB, tabRowKey(4)).error).toBe("second failed");
  });

  it("Try again replays the failed payload, not the edited draft", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, rename(3, "First name"));
    const failed = tabActionFailed(
      first.state,
      tabRowKey(3),
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const started = retryTabAction(failed, tabRowKey(3))!;
    expect(started.requestId).toBe(first.requestId! + 1);
    expect(started.payload).toEqual(rename(3, "First name"));
    expect(tabActionView(started.state, tabRowKey(3))).toEqual({
      busy: true,
      action: "rename",
      error: null,
      payload: null,
    });
    const other = beginTabAction(INITIAL_TAB_ACTION, openUrl());
    const failedOther = tabActionFailed(
      other.state,
      "open-url",
      other.requestId!,
      "gateway down",
    );
    const replay = retryTabAction(failedOther, "open-url")!;
    expect(replay.payload).toEqual(openUrl());
  });

  it("Try again does nothing without a failure", () => {
    expect(retryTabAction(INITIAL_TAB_ACTION, "new-tab")).toBeNull();
    const busy = beginTabAction(INITIAL_TAB_ACTION, newTab());
    expect(retryTabAction(busy.state, "new-tab")).toBeNull();
  });

  it("starting an action clears only its own failure", () => {
    const a = beginTabAction(INITIAL_TAB_ACTION, rename(3, "A"));
    const b = beginTabAction(a.state, rename(4, "B"));
    const failedA = tabActionFailed(b.state, tabRowKey(3), a.requestId!, "first");
    const failedB = tabActionFailed(failedA, tabRowKey(4), b.requestId!, "second");
    const again = beginTabAction(failedB, rename(3, "A2"));
    expect(again.started).toBe(true);
    expect(tabActionView(again.state, tabRowKey(3)).error).toBeNull();
    expect(tabActionView(again.state, tabRowKey(4)).error).toBe("second");
  });

  it("editing a draft clears only that key's failure", () => {
    const a = beginTabAction(INITIAL_TAB_ACTION, rename(3, "A"));
    const b = beginTabAction(a.state, rename(4, "B"));
    const failedA = tabActionFailed(b.state, tabRowKey(3), a.requestId!, "first");
    const failedB = tabActionFailed(failedA, tabRowKey(4), b.requestId!, "second");
    const cleared = clearTabActionFailure(failedB, tabRowKey(3));
    expect(tabActionView(cleared, tabRowKey(3)).error).toBeNull();
    expect(tabActionView(cleared, tabRowKey(4)).error).toBe("second");
    expect(clearTabActionFailure(cleared, tabRowKey(3))).toBe(cleared);
  });

  it("a late reply after reset never settles a fresh request for the same key", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    const reset = resetTabActions(first.state);
    expect(tabActionView(reset, "new-tab")).toEqual(IDLE);
    const fresh = beginTabAction(reset, newTab());
    expect(fresh.started).toBe(true);
    expect(fresh.requestId).toBe(2);
    expect(isTabActionCurrent(fresh.state, "new-tab", first.requestId!)).toBe(false);
    expect(tabActionDone(fresh.state, "new-tab", first.requestId!)).toBe(fresh.state);
    expect(tabActionView(fresh.state, "new-tab").busy).toBe(true);
  });

  it("reset keeps seq monotonic, drops failures, and is a no-op when already empty", () => {
    const started = beginTabAction(INITIAL_TAB_ACTION, revoke("https://a.test"));
    const failed = tabActionFailed(
      started.state,
      revokeOriginKey("https://a.test"),
      started.requestId!,
      "Baton Helper is not responding.",
    );
    expect(tabActionView(failed, revokeOriginKey("https://a.test")).error).toBe(
      "Baton Helper is not responding.",
    );
    expect(tabActionView(failed, revokeOriginKey("https://a.test")).payload).not.toBeNull();
    const afterFailure = resetTabActions(failed);
    expect(afterFailure.seq).toBe(started.requestId!);
    expect(tabActionView(afterFailure, revokeOriginKey("https://a.test"))).toEqual(IDLE);
    expect(retryTabAction(afterFailure, revokeOriginKey("https://a.test"))).toBeNull();
    const pending = beginTabAction(afterFailure, revoke("https://b.test"));
    const reset = resetTabActions(pending.state);
    expect(reset.seq).toBe(pending.requestId!);
    expect(resetTabActions(reset)).toBe(reset);
    expect(resetTabActions(INITIAL_TAB_ACTION)).toBe(INITIAL_TAB_ACTION);
  });

  it("a failure stores the message for its own key only", () => {
    const first = beginTabAction(INITIAL_TAB_ACTION, newTab());
    const failed = tabActionFailed(
      first.state,
      "new-tab",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(tabActionView(failed, "new-tab").error).toBe(
      "Baton Helper is not responding.",
    );
    expect(tabActionView(failed, "open-url").error).toBeNull();
  });
});
