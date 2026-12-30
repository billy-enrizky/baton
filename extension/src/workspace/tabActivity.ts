/// Session-level receipt of tabs Baton opened through the tab action broker.
/// The entry is a view of Chrome tab state, not a second action log: every
/// mutation still goes through the host broker and its audit rows.

export const TAB_ACTIVITY_LIMIT = 6;
export const TAB_ACTIVITY_STORAGE_KEY = "batonTabActivity";

export type TabActivityKind = "open_url" | "open_search" | "new_tab" | "duplicate_tab";
export type TabActivityState = "loading" | "loaded" | "closed";

export type TabActivityEntry = {
  actionId: string;
  kind: TabActivityKind;
  tabId: number;
  windowId: number;
  url: string;
  title: string;
  origin: string;
  state: TabActivityState;
  createdAt: number;
};

export type TabActivityInput = {
  actionId: string;
  kind: TabActivityKind;
  tabId: number;
  windowId?: number;
  url?: string;
  title?: string;
  loading?: boolean;
  now?: number;
};

function originOfUrl(url: string): string {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return "";
    return parsed.origin;
  } catch {
    return "";
  }
}

export function createTabActivity(input: TabActivityInput): TabActivityEntry {
  const url = (input.url ?? "").trim();
  return {
    actionId: input.actionId,
    kind: input.kind,
    tabId: input.tabId,
    windowId: input.windowId ?? -1,
    url,
    title: (input.title ?? "").trim(),
    origin: originOfUrl(url),
    state: input.loading === false ? "loaded" : "loading",
    createdAt: input.now ?? Date.now(),
  };
}

/// One row per tab, newest first, bounded to the last few tabs so a long
/// session cannot grow the strip without limit.
export function rememberTabActivity(
  entries: TabActivityEntry[],
  entry: TabActivityEntry,
): TabActivityEntry[] {
  const rest = entries.filter((candidate) => candidate.tabId !== entry.tabId);
  return [entry, ...rest].slice(0, TAB_ACTIVITY_LIMIT);
}

export function applyTabUpdate(
  entries: TabActivityEntry[],
  tabId: number,
  patch: {
    title?: string;
    url?: string;
    windowId?: number;
    status?: string;
  },
): TabActivityEntry[] {
  let changed = false;
  const next = entries.map((entry) => {
    if (entry.tabId !== tabId) return entry;
    // A closed row is a terminal receipt: a late tab update after close never
    // brings the removed tab back to loading or loaded.
    if (entry.state === "closed") return entry;
    const title = patch.title !== undefined ? patch.title.trim() : entry.title;
    const url = patch.url !== undefined ? patch.url.trim() : entry.url;
    const windowId = patch.windowId !== undefined ? patch.windowId : entry.windowId;
    const state: TabActivityState =
      patch.status === "complete"
        ? "loaded"
        : patch.status === "loading"
          ? "loading"
          : entry.state;
    if (
      title === entry.title &&
      url === entry.url &&
      windowId === entry.windowId &&
      state === entry.state
    ) {
      return entry;
    }
    changed = true;
    return { ...entry, title, url, origin: originOfUrl(url) || entry.origin, windowId, state };
  });
  return changed ? next : entries;
}

export function markTabClosed(
  entries: TabActivityEntry[],
  tabId: number,
): TabActivityEntry[] {
  if (!entries.some((entry) => entry.tabId === tabId && entry.state !== "closed")) {
    return entries;
  }
  return entries.map((entry) =>
    entry.tabId === tabId ? { ...entry, state: "closed" as const } : entry,
  );
}

export type TabActivityReconcileTab = {
  id?: number;
  windowId?: number;
  title?: string;
  url?: string;
  pendingUrl?: string;
  status?: string;
};

/// Rebuilds the strip after a page reload: a row whose tab is gone becomes
/// closed, a row whose tab is still open takes the tab's real load state, and
/// a closed row stays closed. The page was not listening while it was gone, so
/// the stored `loading` state alone can never be trusted.
export function reconcileTabActivity(
  entries: TabActivityEntry[],
  tabs: TabActivityReconcileTab[],
): TabActivityEntry[] {
  const byId = new Map<number, TabActivityReconcileTab>();
  for (const tab of tabs) {
    if (typeof tab.id === "number") byId.set(tab.id, tab);
  }
  let changed = false;
  const next = entries.map((entry) => {
    if (entry.state === "closed") return entry;
    const tab = byId.get(entry.tabId);
    if (!tab) {
      changed = true;
      return { ...entry, state: "closed" as const };
    }
    const state: TabActivityState = tab.status === "loading" ? "loading" : "loaded";
    const url = (tab.pendingUrl || tab.url || entry.url).trim();
    const title = (tab.title ?? entry.title).trim();
    const windowId = typeof tab.windowId === "number" ? tab.windowId : entry.windowId;
    if (
      state === entry.state &&
      url === entry.url &&
      title === entry.title &&
      windowId === entry.windowId
    ) {
      return entry;
    }
    changed = true;
    return {
      ...entry,
      state,
      url,
      title,
      origin: originOfUrl(url) || entry.origin,
      windowId,
    };
  });
  return changed ? next : entries;
}

/// Combines rows already in memory with rows restored from session storage
/// after a reload. Rows added while the restore was in flight stay first,
/// stored rows fill in the rest, and the list keeps one row per tab and its
/// cap.
export function mergeTabActivity(
  current: TabActivityEntry[],
  restored: TabActivityEntry[],
): TabActivityEntry[] {
  if (current.length === 0) return restored.slice(0, TAB_ACTIVITY_LIMIT);
  if (restored.length === 0) return current.slice(0, TAB_ACTIVITY_LIMIT);
  const seen = new Set(current.map((entry) => entry.tabId));
  const merged = current.slice(0, TAB_ACTIVITY_LIMIT);
  for (const entry of restored) {
    if (seen.has(entry.tabId)) continue;
    seen.add(entry.tabId);
    merged.push(entry);
    if (merged.length >= TAB_ACTIVITY_LIMIT) break;
  }
  return merged;
}

export function tabActivityLabel(entry: TabActivityEntry): string {
  return entry.title || entry.origin || entry.url || "New tab";
}

export function tabActivityStatusLabel(state: TabActivityState): string {
  switch (state) {
    case "loading":
      return "Loading";
    case "loaded":
      return "Loaded";
    case "closed":
      return "Closed";
  }
}

/// Storage is user-visible state, so a malformed record is dropped rather
/// than trusted back into the strip.
export function parseStoredTabActivity(value: unknown): TabActivityEntry[] {
  if (!Array.isArray(value)) return [];
  const entries: TabActivityEntry[] = [];
  for (const item of value) {
    if (typeof item !== "object" || item === null) continue;
    const raw = item as Record<string, unknown>;
    if (
      typeof raw.actionId !== "string" ||
      typeof raw.tabId !== "number" ||
      typeof raw.kind !== "string" ||
      !["open_url", "open_search", "new_tab", "duplicate_tab"].includes(raw.kind)
    ) {
      continue;
    }
    const state = raw.state === "loaded" || raw.state === "closed" ? raw.state : "loading";
    const url = typeof raw.url === "string" ? raw.url : "";
    entries.push({
      actionId: raw.actionId,
      kind: raw.kind as TabActivityKind,
      tabId: raw.tabId,
      windowId: typeof raw.windowId === "number" ? raw.windowId : -1,
      url,
      title: typeof raw.title === "string" ? raw.title : "",
      origin: typeof raw.origin === "string" && raw.origin ? raw.origin : originOfUrl(url),
      state,
      createdAt: typeof raw.createdAt === "number" ? raw.createdAt : 0,
    });
    if (entries.length >= TAB_ACTIVITY_LIMIT) break;
  }
  return entries;
}
