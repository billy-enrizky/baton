const WORKSPACE_PATH = "workspace.html";

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
};

const pending = new Map<number, Pending>();
let nativePort: chrome.runtime.Port | null = null;
let lastError: string | null = null;
let nextId = 1;

function connectNative() {
  if (nativePort) return;
  try {
    const port = chrome.runtime.connectNative("com.baton.host");
    nativePort = port;
    lastError = null;
    port.onMessage.addListener((message: { id?: number }) => {
      if (typeof message?.id !== "number") return;
      const waiter = pending.get(message.id);
      if (!waiter) return;
      pending.delete(message.id);
      waiter.resolve(message);
    });
    port.onDisconnect.addListener(() => {
      const detail = chrome.runtime.lastError?.message ?? "native host disconnected";
      nativePort = null;
      lastError = detail;
      for (const waiter of pending.values()) waiter.reject(new Error(detail));
      pending.clear();
    });
  } catch (error) {
    lastError = String(error);
  }
}

function request(request: Record<string, unknown>) {
  connectNative();
  if (!nativePort) {
    return Promise.reject(new Error(lastError ?? "native host unavailable"));
  }
  const id = typeof request.id === "number" ? request.id : nextId++;
  const message = { ...request, id };
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try {
      nativePort?.postMessage(message);
    } catch (error) {
      pending.delete(id);
      reject(error);
    }
  });
}

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type !== "baton-request") return false;
  request(message.request as Record<string, unknown>).then(
    (response) => sendResponse({ ok: true, response }),
    (error) => sendResponse({ ok: false, error: String(error) }),
  );
  return true;
});

chrome.action.onClicked.addListener((tab) => {
  if (tab.id !== undefined) {
    void chrome.storage.session.set({ activeTabGrantId: tab.id });
  }
  void chrome.tabs.create({ url: chrome.runtime.getURL(WORKSPACE_PATH) });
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

connectNative();
