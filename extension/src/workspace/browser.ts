import { request } from "./catalog";

export type TabInfo = {
  id: number;
  windowId: number;
  title: string;
  url: string;
  active: boolean;
  pinned: boolean;
  muted: boolean;
  discarded: boolean;
  incognito: boolean;
  groupId: number;
  index: number;
};

export type Snapshot = {
  origin: string;
  url: string;
  title: string;
  text: string;
  bytes: number;
  truncated: boolean;
  trust: "untrusted_page";
  injection_signals: string[];
};

export function originOf(url: string): string | null {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return parsed.origin;
  } catch {
    return null;
  }
}

function originPattern(origin: string): string {
  return `${origin}/*`;
}

function toTabInfo(tab: chrome.tabs.Tab): TabInfo | null {
  if (tab.id === undefined || tab.windowId === undefined) return null;
  return {
    id: tab.id,
    windowId: tab.windowId,
    title: tab.title ?? "",
    url: tab.url ?? "",
    active: tab.active,
    pinned: tab.pinned,
    muted: tab.mutedInfo?.muted ?? false,
    discarded: tab.discarded,
    incognito: tab.incognito,
    groupId: tab.groupId ?? -1,
    index: tab.index ?? 0,
  };
}

export async function readTabs(): Promise<TabInfo[]> {
  const tabs = await chrome.tabs.query({});
  return tabs.flatMap((tab) => {
    const info = toTabInfo(tab);
    return info ? [info] : [];
  });
}

export async function auditTabs(tabs: TabInfo[]): Promise<void> {
  for (let start = 0; start < tabs.length; start += 500) {
    await request("tab-metadata-read", { tabs: tabs.slice(start, start + 500) });
  }
}

export async function listGrants(): Promise<string[]> {
  const result = await request<{ origins: string[] }>("tab-grants");
  return result.origins;
}

export async function grantOrigin(origin: string): Promise<void> {
  const granted = await chrome.permissions.request({
    origins: [originPattern(origin)],
  });
  if (!granted) throw new Error("Permission was not granted");
  try {
    await request("tab-grant-create", { origin });
  } catch (error) {
    await chrome.permissions.remove({ origins: [originPattern(origin)] }).catch(() => false);
    throw error;
  }
}

export async function revokeOrigin(origin: string): Promise<void> {
  let chromeFailure: unknown = null;
  try {
    await chrome.permissions.remove({ origins: [originPattern(origin)] });
  } catch (error) {
    chromeFailure = error;
  }
  await request("tab-grant-revoke", { origin });
  if (chromeFailure) throw chromeFailure;
}

async function capture(tab: TabInfo, via: "origin" | "activeTab"): Promise<Snapshot> {
  const origin = originOf(tab.url);
  if (!origin) throw new Error("This page cannot be read");
  const [injection] = await chrome.scripting.executeScript({
    target: { tabId: tab.id },
    func: () => ({
      url: location.href,
      title: document.title,
      text: document.body?.innerText ?? "",
    }),
  });
  const result = injection?.result;
  if (!result) throw new Error("No page content returned");
  return request<Snapshot>("tab-snapshot", {
    url: result.url,
    title: result.title,
    text: result.text,
    via,
  });
}

export async function readTab(tab: TabInfo): Promise<Snapshot> {
  return capture(tab, "origin");
}

export async function readActiveTab(): Promise<Snapshot> {
  const stored = await chrome.storage.session.get("activeTabGrantId");
  const id = typeof stored.activeTabGrantId === "number" ? stored.activeTabGrantId : null;
  if (id === null) {
    throw new Error("Click the Baton toolbar button on the page you want to read");
  }
  let tab: chrome.tabs.Tab;
  try {
    tab = await chrome.tabs.get(id);
  } catch {
    throw new Error("The granted tab is no longer available");
  }
  const info = toTabInfo(tab);
  if (!info) throw new Error("The granted tab is no longer available");
  return capture(info, "activeTab");
}

export type TabActionKind =
  | "open_url"
  | "open_search"
  | "close_tab"
  | "close_tabs_matching"
  | "move_tab"
  | "pin_tab"
  | "mute_tab"
  | "reload_tab"
  | "discard_tab"
  | "duplicate_tab"
  | "group_tabs"
  | "restore_closed_tab";

export type TabActionRecord = {
  actionId: string;
  kind: TabActionKind;
};

export type UndoResult = {
  restored?: boolean;
  reopened?: number;
  closed?: boolean;
  moved?: boolean;
  pinned?: boolean;
  muted?: boolean;
  reloaded?: boolean;
  ungrouped?: boolean;
};

const GROUP_COLORS = [
  "grey",
  "blue",
  "red",
  "yellow",
  "green",
  "pink",
  "purple",
  "cyan",
  "orange",
] as const;

function groupColor(origin: string): chrome.tabGroups.Color {
  let hash = 0;
  for (const char of origin) hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
  return GROUP_COLORS[hash % GROUP_COLORS.length] as chrome.tabGroups.Color;
}

function groupTitle(origin: string): string {
  try {
    return new URL(origin).hostname;
  } catch {
    return "Tabs";
  }
}

async function beginTabAction(
  kind: TabActionKind,
  target: Record<string, unknown>,
  reason: string,
  approved: boolean,
): Promise<TabActionRecord> {
  return request<TabActionRecord>("tab-action", {
    kind,
    target,
    reason,
    approved,
  });
}

async function completeTabAction(
  actionId: string,
  result: Record<string, unknown>,
  undo: Record<string, unknown>,
): Promise<void> {
  await request("tab-action-complete", { actionId, result, undo });
}

export async function openUrl(
  url: string,
  reason: string,
): Promise<{ actionId: string; tabId: number }> {
  const { actionId } = await beginTabAction("open_url", { url }, reason, true);
  let tab: chrome.tabs.Tab;
  try {
    tab = await chrome.tabs.create({ url });
  } catch (error) {
    await completeTabAction(actionId, { opened: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  const tabId = tab.id;
  if (tabId === undefined) {
    await completeTabAction(actionId, { opened: false, error: "no tab id" }, {}).catch(
      () => undefined,
    );
    throw new Error("Chrome did not return the opened tab");
  }
  await completeTabAction(actionId, { opened: true, tabId }, { tabId, url });
  return { actionId, tabId };
}

export async function openSearch(
  query: string,
  reason: string,
): Promise<{ actionId: string; tabId: number }> {
  const url = `https://www.google.com/search?q=${encodeURIComponent(query)}`;
  const { actionId } = await beginTabAction("open_search", { query, url }, reason, true);
  let tab: chrome.tabs.Tab;
  try {
    tab = await chrome.tabs.create({ url });
  } catch (error) {
    await completeTabAction(actionId, { opened: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  const tabId = tab.id;
  if (tabId === undefined) {
    await completeTabAction(actionId, { opened: false, error: "no tab id" }, {}).catch(
      () => undefined,
    );
    throw new Error("Chrome did not return the opened tab");
  }
  await completeTabAction(actionId, { opened: true, tabId }, { tabId, url });
  return { actionId, tabId };
}

export async function closeTab(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction(
    "close_tab",
    { tabId: tab.id, windowId: tab.windowId, url: tab.url, title: tab.title },
    reason,
    true,
  );
  try {
    await chrome.tabs.remove(tab.id);
  } catch (error) {
    await completeTabAction(
      actionId,
      { closed: false, error: String(error) },
      { urls: [tab.url] },
    ).catch(() => undefined);
    throw error;
  }
  await completeTabAction(actionId, { closed: true }, { urls: [tab.url] });
  return { actionId };
}

export async function reopenUrls(
  urls: string[],
  reason: string,
): Promise<{ actionId: string; tabIds: number[] }> {
  const { actionId } = await beginTabAction(
    "restore_closed_tab",
    { urls },
    reason,
    true,
  );
  const tabIds: number[] = [];
  try {
    for (const url of urls) {
      const tab = await chrome.tabs.create({ url });
      if (tab.id !== undefined) tabIds.push(tab.id);
    }
  } catch (error) {
    await completeTabAction(
      actionId,
      { reopened: tabIds.length, error: String(error) },
      { tabIds },
    ).catch(() => undefined);
    throw error;
  }
  await completeTabAction(actionId, { reopened: tabIds.length }, { tabIds, urls });
  return { actionId, tabIds };
}

export async function moveTab(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction("move_tab", { tabId: tab.id }, reason, true);
  try {
    await chrome.windows.create({ tabId: tab.id });
  } catch (error) {
    await completeTabAction(actionId, { moved: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  await completeTabAction(
    actionId,
    { moved: true },
    { tabId: tab.id, windowId: tab.windowId, index: tab.index },
  );
  return { actionId };
}

export async function setPinned(
  tab: TabInfo,
  pinned: boolean,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction(
    "pin_tab",
    { tabId: tab.id, pinned },
    reason,
    true,
  );
  try {
    await chrome.tabs.update(tab.id, { pinned });
  } catch (error) {
    await completeTabAction(actionId, { pinned, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  await completeTabAction(actionId, { pinned }, { tabId: tab.id, pinned: !pinned });
  return { actionId };
}

export async function setMuted(
  tab: TabInfo,
  muted: boolean,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction(
    "mute_tab",
    { tabId: tab.id, muted },
    reason,
    true,
  );
  try {
    await chrome.tabs.update(tab.id, { muted });
  } catch (error) {
    await completeTabAction(actionId, { muted, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  await completeTabAction(actionId, { muted }, { tabId: tab.id, muted: !muted });
  return { actionId };
}

export async function reloadTab(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction("reload_tab", { tabId: tab.id }, reason, true);
  try {
    await chrome.tabs.reload(tab.id);
  } catch (error) {
    await completeTabAction(actionId, { reloaded: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  await completeTabAction(actionId, { reloaded: true }, { tabId: tab.id, url: tab.url });
  return { actionId };
}

export async function duplicateTab(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string; tabId: number }> {
  const { actionId } = await beginTabAction(
    "duplicate_tab",
    { tabId: tab.id },
    reason,
    true,
  );
  let copy: chrome.tabs.Tab | undefined;
  try {
    copy = await chrome.tabs.duplicate(tab.id);
  } catch (error) {
    await completeTabAction(actionId, { duplicated: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  const tabId = copy?.id;
  if (tabId === undefined) {
    await completeTabAction(actionId, { duplicated: false, error: "no tab id" }, {}).catch(
      () => undefined,
    );
    throw new Error("Chrome did not return the duplicated tab");
  }
  await completeTabAction(
    actionId,
    { duplicated: true, tabId },
    { tabId, url: tab.url },
  );
  return { actionId, tabId };
}

export async function discardTab(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string }> {
  const { actionId } = await beginTabAction(
    "discard_tab",
    { tabId: tab.id },
    reason,
    true,
  );
  let discarded: chrome.tabs.Tab | undefined;
  try {
    discarded = await chrome.tabs.discard(tab.id);
  } catch (error) {
    await completeTabAction(actionId, { discarded: false, error: String(error) }, {}).catch(
      () => undefined,
    );
    throw error;
  }
  // Chrome replaces the tab id when discarding a tab; record the new id so
  // undo reloads the discarded tab instead of targeting the dead id.
  const discardedId = discarded?.id ?? tab.id;
  await completeTabAction(
    actionId,
    { discarded: true, tabId: discardedId },
    { tabId: discardedId, url: tab.url },
  );
  return { actionId };
}

export async function closeTabsMatching(
  origin: string,
  reason: string,
): Promise<{ actionId: string; count: number }> {
  const tabs = await readTabs();
  const matches = tabs.filter((tab) => originOf(tab.url) === origin);
  if (matches.length === 0) throw new Error("No tabs match this origin");
  const urls = matches.map((tab) => tab.url);
  const { actionId } = await beginTabAction(
    "close_tabs_matching",
    { origin, tabIds: matches.map((tab) => tab.id), urls },
    reason,
    true,
  );
  try {
    await chrome.tabs.remove(matches.map((tab) => tab.id));
  } catch (error) {
    await completeTabAction(
      actionId,
      { closed: false, error: String(error) },
      { urls },
    ).catch(() => undefined);
    throw error;
  }
  await completeTabAction(actionId, { closed: matches.length }, { urls });
  return { actionId, count: matches.length };
}

export async function groupTabs(
  tab: TabInfo,
  reason: string,
): Promise<{ actionId: string; groupId: number; count: number }> {
  const origin = originOf(tab.url);
  if (!origin) throw new Error("This page cannot be grouped");
  if (tab.groupId !== -1) throw new Error("Tab is already in a group");
  const hasPermission = await chrome.permissions.contains({ permissions: ["tabGroups"] });
  if (!hasPermission) {
    const granted = await chrome.permissions.request({ permissions: ["tabGroups"] });
    if (!granted) throw new Error("Tab grouping permission was not granted");
  }
  const tabs = await readTabs();
  const matches = tabs.filter(
    (candidate) =>
      candidate.windowId === tab.windowId &&
      !candidate.pinned &&
      candidate.groupId === -1 &&
      originOf(candidate.url) === origin,
  );
  if (!matches.some((candidate) => candidate.id === tab.id)) {
    throw new Error("Tab is no longer available");
  }
  const tabIds = matches.map((candidate) => candidate.id);
  const title = groupTitle(origin);
  const color = groupColor(origin);
  const { actionId } = await beginTabAction(
    "group_tabs",
    { origin, tabIds, title, color },
    reason,
    true,
  );
  let groupId: number;
  try {
    groupId = (await chrome.tabs.group({
      tabIds: tabIds as [number, ...number[]],
    })) as number;
    await chrome.tabGroups.update(groupId, { title, color });
  } catch (error) {
    await chrome.tabs.ungroup(tabIds as [number, ...number[]]).catch(() => undefined);
    await completeTabAction(
      actionId,
      { grouped: false, error: String(error) },
      { previousGroups: matches.map((candidate) => ({ tabId: candidate.id, groupId: -1 })) },
    ).catch(() => undefined);
    throw error;
  }
  await completeTabAction(
    actionId,
    { grouped: tabIds.length, groupId, title, color },
    {
      previousGroups: matches.map((candidate) => ({
        tabId: candidate.id,
        groupId: candidate.groupId,
      })),
      groupId,
    },
  );
  return { actionId, groupId, count: tabIds.length };
}

export async function hasSessionsPermission(): Promise<boolean> {
  return chrome.permissions.contains({ permissions: ["sessions"] });
}

export async function requestSessionsPermission(): Promise<boolean> {
  return chrome.permissions.request({ permissions: ["sessions"] });
}

async function undoClosedUrls(urls: string[]): Promise<UndoResult> {
  if (await hasSessionsPermission()) {
    const sessions = await chrome.sessions.getRecentlyClosed({ maxResults: 25 });
    const match =
      sessions.find((session) => session.tab?.url && urls.includes(session.tab.url)) ??
      sessions.find((session) =>
        session.window?.tabs?.some((tab) => tab.url && urls.includes(tab.url)),
      );
    if (match) {
      await chrome.sessions.restore(match.tab?.sessionId ?? match.window?.sessionId);
      return { restored: true };
    }
  }
  const reopened = await reopenUrls(urls, "Reopen last closed tab");
  return { reopened: reopened.tabIds.length };
}

export async function undoTabAction(actionId: string): Promise<UndoResult> {
  const record = await request<{ kind: TabActionKind; undo: Record<string, unknown> }>(
    "tab-action-undo",
    { actionId },
  );
  let result: UndoResult = {};
  if (record.kind === "open_url" || record.kind === "open_search") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const url = typeof record.undo.url === "string" ? record.undo.url : null;
    if (tabId !== null) {
      const tab = await chrome.tabs.get(tabId).catch(() => null);
      if (tab && (url === null || tab.url === url)) {
        await chrome.tabs.remove(tabId).catch(() => undefined);
        result = { closed: true };
      }
    }
  } else if (record.kind === "restore_closed_tab") {
    const tabIds = Array.isArray(record.undo.tabIds)
      ? record.undo.tabIds.filter((id): id is number => typeof id === "number")
      : [];
    const urls = Array.isArray(record.undo.urls)
      ? record.undo.urls.filter((url): url is string => typeof url === "string")
      : [];
    const closable: number[] = [];
    for (const [index, tabId] of tabIds.entries()) {
      const tab = await chrome.tabs.get(tabId).catch(() => null);
      if (tab && tab.url === urls[index]) closable.push(tabId);
    }
    if (closable.length > 0) {
      await chrome.tabs.remove(closable).catch(() => undefined);
      result = { closed: true };
    }
  } else if (record.kind === "close_tab" || record.kind === "close_tabs_matching") {
    const urls = Array.isArray(record.undo.urls)
      ? record.undo.urls.filter((url): url is string => typeof url === "string")
      : [];
    result = await undoClosedUrls(urls);
  } else if (record.kind === "move_tab") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const windowId = typeof record.undo.windowId === "number" ? record.undo.windowId : null;
    const index = typeof record.undo.index === "number" ? record.undo.index : -1;
    if (tabId !== null && windowId !== null) {
      await chrome.tabs.move(tabId, { windowId, index }).catch(() => undefined);
      result = { moved: true };
    }
  } else if (record.kind === "pin_tab") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const pinned = record.undo.pinned === true;
    if (tabId !== null) {
      await chrome.tabs.update(tabId, { pinned }).catch(() => undefined);
      result = { pinned };
    }
  } else if (record.kind === "mute_tab") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const muted = record.undo.muted === true;
    if (tabId !== null) {
      await chrome.tabs.update(tabId, { muted }).catch(() => undefined);
      result = { muted };
    }
  } else if (record.kind === "reload_tab" || record.kind === "discard_tab") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const url = typeof record.undo.url === "string" ? record.undo.url : null;
    let targetId = tabId;
    if (record.kind === "discard_tab" && url !== null) {
      const existing =
        targetId !== null ? await chrome.tabs.get(targetId).catch(() => null) : null;
      if (!existing) {
        const tabs = await chrome.tabs.query({});
        targetId = tabs.find((entry) => entry.url === url && entry.discarded)?.id ?? null;
      }
    }
    if (targetId !== null) {
      if (record.kind === "discard_tab") {
        await chrome.tabs.reload(targetId).catch(() => undefined);
      } else if (url !== null) {
        await chrome.tabs.update(targetId, { url }).catch(() => undefined);
      }
      result = { reloaded: true };
    }
  } else if (record.kind === "group_tabs") {
    const previous = Array.isArray(record.undo.previousGroups)
      ? record.undo.previousGroups.filter(
          (entry): entry is { tabId: number; groupId: number } =>
            typeof entry === "object" &&
            entry !== null &&
            typeof (entry as { tabId?: unknown }).tabId === "number" &&
            typeof (entry as { groupId?: unknown }).groupId === "number",
        )
      : [];
    for (const entry of previous) {
      if (entry.groupId >= 0) {
        await chrome.tabs
          .group({ tabIds: [entry.tabId], groupId: entry.groupId })
          .catch(() => undefined);
      } else {
        await chrome.tabs.ungroup(entry.tabId).catch(() => undefined);
      }
    }
    result = { ungrouped: true };
  } else if (record.kind === "duplicate_tab") {
    const tabId = typeof record.undo.tabId === "number" ? record.undo.tabId : null;
    const url = typeof record.undo.url === "string" ? record.undo.url : null;
    if (tabId !== null) {
      const tab = await chrome.tabs.get(tabId).catch(() => null);
      if (tab && (url === null || tab.url === url)) {
        await chrome.tabs.remove(tabId).catch(() => undefined);
        result = { closed: true };
      }
    }
  }
  await request("tab-action-undo-complete", { actionId, result });
  return result;
}
