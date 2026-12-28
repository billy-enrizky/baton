const WORKSPACE_PATH = "workspace.html";
const COLD_START_TIMEOUT_MS = 25000;
const PING_TIMEOUT_MS = 5000;
const DEFAULT_TIMEOUT_MS = 15000;
const LONG_TIMEOUT_MS = 120000;
const TASKS_TIMEOUT_MS = 180000;
const GIT_TIMEOUT_MS = 180000;
const LONG_COMMANDS = new Set([
  "local-import",
  "openbrowser-install",
  "openbrowser-ensure",
  "harness-install",
  "update-check",
  "update-apply",
]);
// Repository hooks (lint-staged, secret scanners) can hold a commit or push
// well past the ordinary request budget.
const GIT_MUTATION_COMMANDS = new Set([
  "git-commit",
  "git-push",
  "git-pr-create",
  "git-pr-review",
  "git-pr-merge",
]);

type Pending = {
  resolve: (value: unknown) => void;
  reject: (reason: Error) => void;
  timer: ReturnType<typeof setTimeout>;
};

const pending = new Map<number, Pending>();
let nativePort: chrome.runtime.Port | null = null;
let portWarmed = false;
let lastError: string | null = null;
let nextId = 1;

function resetNativePort(reason: string) {
  const port = nativePort;
  nativePort = null;
  portWarmed = false;
  lastError = reason;
  if (port) {
    try {
      port.disconnect();
    } catch {
      // Already disconnected.
    }
  }
  for (const waiter of pending.values()) {
    clearTimeout(waiter.timer);
    waiter.reject(new Error(reason));
  }
  pending.clear();
}

function connectNative() {
  if (nativePort) return;
  try {
    const port = chrome.runtime.connectNative("com.baton.host");
    nativePort = port;
    portWarmed = false;
    lastError = null;
    port.onMessage.addListener((message: { id?: number }) => {
      portWarmed = true;
      if (typeof message?.id !== "number") return;
      const waiter = pending.get(message.id);
      if (!waiter) return;
      pending.delete(message.id);
      clearTimeout(waiter.timer);
      waiter.resolve(message);
    });
    port.onDisconnect.addListener(() => {
      if (nativePort !== port) return;
      const detail = chrome.runtime.lastError?.message ?? "native host disconnected";
      resetNativePort(detail);
    });
  } catch (error) {
    lastError = String(error);
  }
}

function timeoutForCommand(command: string): number {
  if (command === "tasks-list" || command === "task-start") {
    return TASKS_TIMEOUT_MS;
  }
  if (LONG_COMMANDS.has(command)) {
    return LONG_TIMEOUT_MS;
  }
  if (GIT_MUTATION_COMMANDS.has(command)) {
    return GIT_TIMEOUT_MS;
  }
  // Cold-starting baton serve and bootstrapping credentials can take up to
  // 15s + 10s in native_host.rs; give an unwarmed port headroom above that,
  // and keep ping crisp once the port has answered.
  if (!portWarmed) {
    return COLD_START_TIMEOUT_MS;
  }
  if (command === "ping") {
    return PING_TIMEOUT_MS;
  }
  return DEFAULT_TIMEOUT_MS;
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
    const timeout = timeoutForCommand(command);
    const timer = setTimeout(() => {
      if (!pending.delete(id)) return;
      const detail =
        command === "ping"
          ? "native host ping timed out"
          : command
            ? `native host timed out (${command})`
            : "native host timed out";
      if (!portWarmed || command === "ping" || command === "status") {
        // Tear down a wedged port so the next call respawns the native host.
        resetNativePort(detail);
      }
      reject(new Error(detail));
    }, timeout);
    pending.set(id, { resolve, reject, timer });
    try {
      nativePort?.postMessage(message);
    } catch (error) {
      clearTimeout(timer);
      pending.delete(id);
      resetNativePort(String(error));
      reject(error);
    }
  });
}

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type !== "baton-request") return false;
  request(message.request as Record<string, unknown>).then(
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

connectNative();
