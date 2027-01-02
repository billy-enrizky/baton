import { describe, expect, it } from "bun:test";
import type { TabGroupInfo, TabInfo } from "../src/workspace/browser";
import {
  TAB_GROUP_COLOR_HEX,
  defaultGroupName,
  filterTabList,
  groupChoicesForTabs,
  groupNameError,
  tabGroupTitle,
  tabListSections,
  windowNumber,
  type TabListSection,
} from "../src/workspace/tabGroupAction";
import {
  INITIAL_TAB_ACTION,
  beginTabAction,
  retryTabAction,
  tabActionKey,
  tabActionView,
  tabGroupKey,
} from "../src/workspace/tabAction";

function tab(id: number, overrides: Partial<TabInfo> = {}): TabInfo {
  return {
    id,
    windowId: 1,
    title: `Tab ${id}`,
    url: `https://example.com/${id}`,
    active: false,
    pinned: false,
    muted: false,
    discarded: false,
    incognito: false,
    groupId: -1,
    index: id,
    ...overrides,
  };
}

function group(id: number, overrides: Partial<TabGroupInfo> = {}): TabGroupInfo {
  return {
    id,
    windowId: 1,
    title: `Group ${id}`,
    color: "blue",
    collapsed: false,
    ...overrides,
  };
}

function expectGroup(section: TabListSection | undefined) {
  if (!section || section.kind !== "group") throw new Error("expected group section");
  return section;
}

function expectUngrouped(section: TabListSection | undefined) {
  if (!section || section.kind !== "ungrouped") {
    throw new Error("expected ungrouped section");
  }
  return section;
}

describe("tab group helpers", () => {
  it("names and titles groups plainly", () => {
    expect(defaultGroupName(1)).toBe("Group 1 tab");
    expect(defaultGroupName(3)).toBe("Group 3 tabs");
    expect(tabGroupTitle(group(1, { title: "  Research  " }))).toBe("Research");
    expect(tabGroupTitle(group(1, { title: "   " }))).toBe("Untitled group");
    expect(tabGroupTitle(null)).toBe("Group");
  });

  it("validates the group name before any request", () => {
    expect(groupNameError("")).toBe("Enter a group name");
    expect(groupNameError("   ")).toBe("Enter a group name");
    expect(groupNameError("Research")).toBeNull();
    expect(groupNameError("x".repeat(65))).toBe("Keep the group name under 64 characters");
  });

  it("maps every Chrome group color to a square chip color", () => {
    for (const color of Object.keys(TAB_GROUP_COLOR_HEX)) {
      expect(TAB_GROUP_COLOR_HEX[color as keyof typeof TAB_GROUP_COLOR_HEX]).toMatch(
        /^#[0-9a-f]{6}$/,
      );
    }
    expect(Object.keys(TAB_GROUP_COLOR_HEX).length).toBe(9);
  });

  it("filters tabs by every word across title and URL", () => {
    const tabs = [tab(1, { title: "Docs", url: "https://docs.example.com/a" }), tab(2)];
    expect(filterTabList(tabs, "").length).toBe(2);
    expect(filterTabList(tabs, "example 2").map((entry) => entry.id)).toEqual([2]);
    expect(filterTabList(tabs, "docs example").map((entry) => entry.id)).toEqual([1]);
    expect(filterTabList(tabs, "missing")).toEqual([]);
  });

  it("builds group sections first with collapsed state, then ungrouped", () => {
    const tabs = [
      tab(1, { groupId: 5 }),
      tab(2),
      tab(3, { groupId: 5 }),
      tab(4, { windowId: 2 }),
    ];
    const sections = tabListSections(tabs, [group(5, { collapsed: true })], "", true);
    expect(sections.map((section) => section.key)).toEqual([
      "group:5",
      "ungrouped:1",
      "ungrouped:2",
    ]);
    const first = expectGroup(sections[0]);
    expect(first.tabs.map((entry) => entry.id)).toEqual([1, 3]);
    expect(first.collapsed).toBe(true);
    expect(expectUngrouped(sections[1]).tabs.map((entry) => entry.id)).toEqual([2]);
  });

  it("keeps a collapsed group open while a filter matches inside it", () => {
    const tabs = [tab(1, { groupId: 5, title: "Notes" }), tab(2, { title: "Other" })];
    const sections = tabListSections(tabs, [group(5, { collapsed: true })], "notes", true);
    const first = expectGroup(sections[0]);
    expect(first.collapsed).toBe(false);
    expect(first.tabs.map((entry) => entry.id)).toEqual([1]);
  });

  it("falls back to one flat list when groups are unavailable or absent", () => {
    const tabs = [tab(1, { groupId: 5 }), tab(2)];
    expect(tabListSections(tabs, [group(5)], "", false)).toEqual([
      { kind: "ungrouped", key: "ungrouped", windowId: null, tabs },
    ]);
    expect(tabListSections(tabs, [], "", true)).toEqual([
      { kind: "ungrouped", key: "ungrouped", windowId: null, tabs },
    ]);
    expect(tabListSections([], [], "", true)).toEqual([]);
  });

  it("offers only same-window groups the tab is not already in", () => {
    const tabInWindow1 = tab(1, { windowId: 1, groupId: 5 });
    const groups = [
      group(5, { windowId: 1 }),
      group(6, { windowId: 1 }),
      group(7, { windowId: 2 }),
    ];
    expect(groupChoicesForTabs(groups, [tabInWindow1]).map((entry) => entry.id)).toEqual([6]);
    expect(groupChoicesForTabs(groups, [tab(2, { windowId: 2 })]).map((entry) => entry.id)).toEqual([
      7,
    ]);
    expect(groupChoicesForTabs(groups, [tab(3, { pinned: true })])).toEqual([]);
    expect(groupChoicesForTabs(groups, [])).toEqual([]);
  });

  it("numbers windows by load order and falls back to the id", () => {
    const windows = [{ id: 10 }, { id: 20 }];
    expect(windowNumber(windows, 20)).toBe(2);
    expect(windowNumber(windows, 99)).toBe(99);
  });
});

describe("group action keys", () => {
  it("keys every action on one group to group:<id>", () => {
    const g = group(5);
    const members = [tab(1, { groupId: 5 })];
    expect(tabActionKey({ kind: "update-group", group: g, changes: { color: "red" } })).toBe(
      "group:5",
    );
    expect(tabActionKey({ kind: "ungroup-group", group: g, tabs: members })).toBe("group:5");
    expect(tabActionKey({ kind: "close-group", group: g, tabs: members })).toBe("group:5");
    expect(tabGroupKey(5)).toBe("group:5");
  });

  it("keeps new row actions on the tab:<id> key", () => {
    const t = tab(9);
    expect(tabActionKey({ kind: "move-to-window", tab: t, windowId: 2 })).toBe("tab:9");
    expect(
      tabActionKey({ kind: "move-to-group", tab: t, group: group(5) }),
    ).toBe("tab:9");
    expect(tabActionKey({ kind: "ungroup-tab", tab: t, group: null })).toBe("tab:9");
  });

  it("drops a repeat group click while the same group is busy, not another group", () => {
    const g = group(5);
    const began = beginTabAction(INITIAL_TAB_ACTION, {
      kind: "update-group",
      group: g,
      changes: { collapsed: true },
    });
    expect(began.started).toBe(true);
    const repeat = beginTabAction(began.state, {
      kind: "update-group",
      group: g,
      changes: { color: "red" },
    });
    expect(repeat.started).toBe(false);
    const other = beginTabAction(began.state, {
      kind: "update-group",
      group: group(6),
      changes: { color: "red" },
    });
    expect(other.started).toBe(true);
  });

  it("replays the exact group payload after a failure", () => {
    const g = group(5);
    const payload = { kind: "close-group" as const, group: g, tabs: [tab(1, { groupId: 5 })] };
    const began = beginTabAction(INITIAL_TAB_ACTION, payload);
    const failed = (() => {
      const state = began.state;
      const pending = { ...state.pending };
      delete pending["group:5"];
      return {
        seq: state.seq,
        pending,
        failures: {
          "group:5": { key: "group:5", message: "Baton Helper is not responding.", payload },
        },
      };
    })();
    const view = tabActionView(failed, "group:5");
    expect(view.error).toBe("Baton Helper is not responding.");
    const retry = retryTabAction(failed, "group:5");
    expect(retry?.payload).toEqual(payload);
    expect(tabActionView(retry?.state ?? INITIAL_TAB_ACTION, "group:5").busy).toBe(true);
  });

  it("gives group selected and enable groups their own keys", () => {
    expect(tabActionKey({ kind: "enable-groups" })).toBe("enable-groups");
    expect(
      tabActionKey({
        kind: "group-selected",
        tabs: [tab(1)],
        name: "Group 1 tab",
        color: "blue",
      }),
    ).toBe("group-selected");
  });
});
