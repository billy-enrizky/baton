/// Pure helpers for the Browser tab group surface: color marks, section
/// building for the grouped tab list, the group action key, name validation,
/// and the choices a tab can move into. The request lifecycle itself lives in
/// `tabAction.ts` so every Browser action keeps one per-key spinner, failure,
/// exact-payload retry, and monotonic request id.

import type { TabGroupColor, TabGroupInfo, TabInfo } from "./browser";
import { tabGroupKey } from "./tabAction";

/// A square chip, one color per Chrome tab group color, so a group reads by
/// its color mark without a colored border or glow.
export const TAB_GROUP_COLOR_HEX: Record<TabGroupColor, string> = {
  grey: "#9aa0a6",
  blue: "#1a73e8",
  red: "#d93025",
  yellow: "#f9ab00",
  green: "#188038",
  pink: "#d01884",
  purple: "#a142f4",
  cyan: "#007b83",
  orange: "#fa903e",
};

export function tabGroupTitle(group: TabGroupInfo | null | undefined): string {
  if (!group) return "Group";
  return group.title.trim() || "Untitled group";
}

export function defaultGroupName(count: number): string {
  return `Group ${count} ${count === 1 ? "tab" : "tabs"}`;
}

export function groupNameError(name: string): string | null {
  const trimmed = name.trim();
  if (!trimmed) return "Enter a group name";
  if (trimmed.length > 64) return "Keep the group name under 64 characters";
  return null;
}

export function filterTabList(tabs: TabInfo[], query: string): TabInfo[] {
  const tokens = query
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  if (tokens.length === 0) return tabs;
  return tabs.filter((tab) => {
    const haystack = `${tab.title} ${tab.url}`.toLowerCase();
    return tokens.every((token) => haystack.includes(token));
  });
}

export type TabListSection =
  | {
      kind: "group";
      key: string;
      group: TabGroupInfo;
      tabs: TabInfo[];
      collapsed: boolean;
    }
  | { kind: "ungrouped"; key: string; windowId: number | null; tabs: TabInfo[] };

/// Builds the displayed sections from the loaded tabs and groups. Groups come
/// in first-seen order, ungrouped tabs follow per window, an active filter
/// keeps a collapsed group open so matches stay visible, and a missing
/// permission or no groups falls back to one flat list.
export function tabListSections(
  tabs: TabInfo[],
  groups: TabGroupInfo[],
  query: string,
  groupsAvailable: boolean,
): TabListSection[] {
  const visible = filterTabList(tabs, query);
  if (visible.length === 0) return [];
  const filtering = query.trim().length > 0;
  if (!groupsAvailable || groups.length === 0) {
    return [
      {
        kind: "ungrouped",
        key: "ungrouped",
        windowId: null,
        tabs: visible,
      },
    ];
  }
  const groupById = new Map(groups.map((group) => [group.id, group]));
  const groupOrder: number[] = [];
  const grouped = new Map<number, TabInfo[]>();
  const ungroupedByWindow = new Map<number, TabInfo[]>();
  for (const tab of visible) {
    const group = tab.groupId >= 0 ? groupById.get(tab.groupId) : undefined;
    if (group) {
      if (!grouped.has(group.id)) {
        grouped.set(group.id, []);
        groupOrder.push(group.id);
      }
      grouped.get(group.id)?.push(tab);
    } else {
      const current = ungroupedByWindow.get(tab.windowId) ?? [];
      current.push(tab);
      ungroupedByWindow.set(tab.windowId, current);
    }
  }
  const sections: TabListSection[] = [];
  for (const groupId of groupOrder) {
    const group = groupById.get(groupId);
    if (!group) continue;
    sections.push({
      kind: "group",
      key: tabGroupKey(group.id),
      group,
      tabs: grouped.get(groupId) ?? [],
      collapsed: group.collapsed && !filtering,
    });
  }
  for (const [windowId, windowTabs] of ungroupedByWindow) {
    sections.push({
      kind: "ungrouped",
      key: `ungrouped:${windowId}`,
      windowId,
      tabs: windowTabs,
    });
  }
  return sections;
}

/// Groups in the same window as the tabs that none of the tabs is already in,
/// offered by the row Move to group menu.
export function groupChoicesForTabs(
  groups: TabGroupInfo[],
  tabs: TabInfo[],
): TabGroupInfo[] {
  const first = tabs[0];
  if (!first) return [];
  // A pinned tab cannot join a group, so the row menu offers no group moves.
  if (tabs.some((tab) => tab.pinned)) return [];
  const windowId = first.windowId;
  const blocked = new Set(tabs.map((tab) => tab.groupId));
  return groups.filter(
    (group) => group.windowId === windowId && !blocked.has(group.id),
  );
}

export function windowNumber(
  windows: Array<{ id: number }>,
  windowId: number,
): number {
  const index = windows.findIndex((window) => window.id === windowId);
  return index === -1 ? windowId : index + 1;
}
