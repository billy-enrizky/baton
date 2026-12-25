const WORKSPACE_PATH = "workspace.html";
const DEFAULT_TIMEOUT_MS = 15000;
const LONG_TIMEOUT_MS = 120000;
const TASKS_TIMEOUT_MS = 180000;
const LONG_COMMANDS = new Set(["local-import", "openbrowser-install"]);

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: ReturnType<typeof setTimeout>;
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
      clearTimeout(waiter.timer);
      waiter.resolve(message);
    });
    port.onDisconnect.addListener(() => {
      const detail = chrome.runtime.lastError?.message ?? "native host disconnected";
      nativePort = null;
      lastError = detail;
      for (const waiter of pending.values()) {
        clearTimeout(waiter.timer);
        waiter.reject(new Error(detail));
      }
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
  // Pages number their own requests, so two workspaces can reuse an id.
  // The worker owns correlation and must assign a unique id per port.
  const id = nextId++;
  const command = typeof request.command === "string" ? request.command : "";
  const message = { ...request, id };
  return new Promise((resolve, reject) => {
    const timeout =
      command === "tasks-list" || command === "task-start"
        ? TASKS_TIMEOUT_MS
        : LONG_COMMANDS.has(command)
          ? LONG_TIMEOUT_MS
          : DEFAULT_TIMEOUT_MS;
    const timer = setTimeout(() => {
      if (!pending.delete(id)) return;
      reject(new Error("native host timed out"));
    }, timeout);
    pending.set(id, { resolve, reject, timer });
    try {
      nativePort?.postMessage(message);
    } catch (error) {
      clearTimeout(timer);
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

connectNative();
