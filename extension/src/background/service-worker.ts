import { createNativeTransport, type NativePort } from "./transport";

const WORKSPACE_PATH = "workspace.html";

const transport = createNativeTransport({
  connect: () => chrome.runtime.connectNative("com.baton.host") as unknown as NativePort,
  disconnectDetail: () => chrome.runtime.lastError?.message ?? "native host disconnected",
});

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type !== "baton-request") return false;
  transport.request(message.request as Record<string, unknown>).then(
    (response) => sendResponse({ ok: true, response }),
    (error) =>
      sendResponse({
        ok: false,
        error: error instanceof Error ? error.message : String(error),
      }),
  );
  return true;
});

chrome.action.onClicked.addListener((tab) => {
  if (tab.id !== undefined) {
    void chrome.storage.session.set({ activeTabGrantId: tab.id });
  }
  void chrome.tabs.create({ url: chrome.runtime.getURL(WORKSPACE_PATH) });
});

chrome.notifications.onClicked.addListener((notificationId) => {
  void chrome.notifications.clear(notificationId);
  void chrome.tabs.query({ url: chrome.runtime.getURL(WORKSPACE_PATH) }).then((tabs) => {
    const existing = tabs[0];
    if (existing?.id !== undefined) {
      void chrome.tabs.update(existing.id, { active: true });
      if (existing.windowId !== undefined) {
        void chrome.windows.update(existing.windowId, { focused: true });
      }
      return;
    }
    void chrome.tabs.create({ url: chrome.runtime.getURL(WORKSPACE_PATH) });
  });
});

chrome.tabs.onRemoved.addListener((tabId) => {
  void chrome.storage.session.get("activeTabGrantId").then((stored) => {
    if (stored.activeTabGrantId === tabId) {
      return chrome.storage.session.remove("activeTabGrantId");
    }
    return undefined;
  });
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (!changeInfo.url) return;
  void chrome.storage.session.get("activeTabGrantId").then((stored) => {
    if (stored.activeTabGrantId === tabId) {
      return chrome.storage.session.remove("activeTabGrantId");
    }
    return undefined;
  });
});

transport.connectNative();
