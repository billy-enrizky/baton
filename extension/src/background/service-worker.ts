const WORKSPACE_PATH = "workspace.html";

chrome.action.onClicked.addListener(() => {
  void chrome.tabs.create({ url: chrome.runtime.getURL(WORKSPACE_PATH) });
});
