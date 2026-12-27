import { describe, expect, test } from "bun:test";
import {
  TAB_ACTIVITY_LIMIT,
  applyTabUpdate,
  createTabActivity,
  markTabClosed,
  parseStoredTabActivity,
  rememberTabActivity,
  tabActivityLabel,
  tabActivityStatusLabel,
  type TabActivityEntry,
} from "../src/workspace/tabActivity";

const entry = (tabId: number, actionId = `action-${tabId}`): TabActivityEntry =>
  createTabActivity({
    actionId,
    kind: "open_url",
    tabId,
    windowId: 1,
    url: `https://example.com/${tabId}`,
    title: "",
    now: tabId,
  });

describe("tab activity model", () => {
  test("creates a loading entry with the origin filled in", () => {
    const created = entry(1);
    expect(created.state).toBe("loading");
    expect(created.origin).toBe("https://example.com");
    expect(created.createdAt).toBe(1);
    const loaded = createTabActivity({
      actionId: "a",
      kind: "new_tab",
      tabId: 2,
      url: "chrome://newtab",
      loading: false,
    });
    expect(loaded.state).toBe("loaded");
    expect(loaded.origin).toBe("");
  });

  test("keeps one row per tab, newest first, capped at the limit", () => {
    let entries: TabActivityEntry[] = [];
    for (let tabId = 1; tabId <= TAB_ACTIVITY_LIMIT + 3; tabId += 1) {
      entries = rememberTabActivity(entries, entry(tabId));
    }
    expect(entries).toHaveLength(TAB_ACTIVITY_LIMIT);
    expect(entries[0]?.tabId).toBe(TAB_ACTIVITY_LIMIT + 3);
    entries = rememberTabActivity(entries, entry(4, "again"));
    expect(entries.filter((item) => item.tabId === 4)).toHaveLength(1);
    expect(entries[0]?.actionId).toBe("again");
  });

  test("applies Chrome tab updates only when something changed", () => {
    const entries = [entry(1)];
    const unchanged = applyTabUpdate(entries, 1, {});
    expect(unchanged).toBe(entries);
    const loaded = applyTabUpdate(entries, 1, {
      status: "complete",
      title: "Example Domain",
      url: "https://www.example.com/page",
    });
    expect(loaded).not.toBe(entries);
    expect(loaded[0]).toMatchObject({
      state: "loaded",
      title: "Example Domain",
      origin: "https://www.example.com",
    });
    const other = applyTabUpdate(loaded, 99, { status: "complete" });
    expect(other[0]).toBe(loaded[0]);
  });

  test("marks a removed tab closed once and leaves other rows alone", () => {
    const entries = [entry(1), entry(2)];
    const closed = markTabClosed(entries, 1);
    expect(closed[0]?.state).toBe("closed");
    expect(closed[1]?.state).toBe("loading");
    expect(markTabClosed(closed, 1)).toBe(closed);
    expect(markTabClosed(closed, 99)).toBe(closed);
  });

  test("reads labels and status words", () => {
    expect(tabActivityLabel(createTabActivity({ actionId: "a", kind: "open_url", tabId: 1, url: "https://example.com/x" }))).toBe(
      "https://example.com",
    );
    expect(
      tabActivityLabel(
        createTabActivity({ actionId: "a", kind: "open_url", tabId: 1, url: "https://example.com/x", title: "Example" }),
      ),
    ).toBe("Example");
    expect(tabActivityLabel(createTabActivity({ actionId: "a", kind: "new_tab", tabId: 1 }))).toBe("New tab");
    expect(tabActivityStatusLabel("loading")).toBe("Loading");
    expect(tabActivityStatusLabel("loaded")).toBe("Loaded");
    expect(tabActivityStatusLabel("closed")).toBe("Closed");
  });

  test("drops malformed stored entries and caps the list", () => {
    const stored = [
      null,
      { actionId: "x" },
      { actionId: "a", tabId: 1, kind: "unknown" },
      { actionId: "a", tabId: 2, kind: "open_url", url: "https://example.com/2", title: "Two", state: "loaded", windowId: 3, origin: "", createdAt: 5 },
      ...Array.from({ length: 10 }, (_, index) => ({
        actionId: `b${index}`,
        tabId: 10 + index,
        kind: "new_tab",
        state: "loading",
      })),
    ];
    const parsed = parseStoredTabActivity(stored);
    expect(parsed).toHaveLength(TAB_ACTIVITY_LIMIT);
    expect(parsed[0]).toMatchObject({
      actionId: "a",
      tabId: 2,
      state: "loaded",
      origin: "https://example.com",
      windowId: 3,
      createdAt: 5,
    });
    expect(parseStoredTabActivity("nope")).toEqual([]);
  });
});
