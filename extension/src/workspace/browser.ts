import { request } from "./catalog";

export type TabInfo = {
  id: number;
  windowId: number;
  title: string;
  url: string;
  active: boolean;
  pinned: boolean;
  discarded: boolean;
  incognito: boolean;
  groupId: number;
};

export type Snapshot = {
  origin: string;
  url: string;
  title: string;
  text: string;
  bytes: number;
  truncated: boolean;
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
    discarded: tab.discarded,
    incognito: tab.incognito,
    groupId: tab.groupId ?? -1,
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

export type TabActionKind = "open_url" | "open_search" | "close_tab" | "restore_closed_tab";

export type TabActionRecord = {
  actionId: string;
  kind: TabActionKind;
};

export type UndoResult = {
  restored?: boolean;
  reopened?: number;
  closed?: boolean;
};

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

export async function hasSessionsPermission(): Promise<boolean> {
  return chrome.permissions.contains({ permissions: ["sessions"] });
}

export async function requestSessionsPermission(): Promise<boolean> {
  return chrome.permissions.request({ permissions: ["sessions"] });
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
  } else if (record.kind === "close_tab") {
    const urls = Array.isArray(record.undo.urls)
      ? record.undo.urls.filter((url): url is string => typeof url === "string")
      : [];
    if (await hasSessionsPermission()) {
      const sessions = await chrome.sessions.getRecentlyClosed({ maxResults: 25 });
      const match =
        sessions.find((session) => session.tab?.url && urls.includes(session.tab.url)) ??
        sessions.find((session) =>
          session.window?.tabs?.some((tab) => tab.url && urls.includes(tab.url)),
        );
      if (match) {
        await chrome.sessions.restore(match.tab?.sessionId ?? match.window?.sessionId);
        result = { restored: true };
      } else {
        const reopened = await reopenUrls(urls, "Reopen last closed tab");
        result = { reopened: reopened.tabIds.length };
      }
    } else {
      const reopened = await reopenUrls(urls, "Reopen last closed tab");
      result = { reopened: reopened.tabIds.length };
    }
  }
  await request("tab-action-undo-complete", { actionId, result });
  return result;
}
