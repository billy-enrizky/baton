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
