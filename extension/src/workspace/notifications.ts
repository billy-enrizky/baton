export type NotificationApproval = {
  request_id: string;
  summary: string;
};

export type NotificationQuestion = {
  request_id: string;
  questions: { question: string }[];
};

type NotificationOptions = {
  type: "basic";
  iconUrl: string;
  title: string;
  message: string;
  priority: number;
};

type NotificationApi = {
  create: (id: string, options: NotificationOptions) => void;
};

/// Creates one notification per newly seen approval or question while the
/// workspace is hidden. Seen ids are recorded whether or not a notification
/// fires, so returning to the tab does not replay old requests.
export function notifyNewInteractions(
  api: NotificationApi,
  iconUrl: string,
  seen: Set<string>,
  approvals: NotificationApproval[],
  questions: NotificationQuestion[],
  hidden: boolean,
): number {
  if (approvals.length === 0) {
    for (const key of seen) {
      if (key.startsWith("approval:")) seen.delete(key);
    }
  }
  if (questions.length === 0) {
    for (const key of seen) {
      if (key.startsWith("question:")) seen.delete(key);
    }
  }
  const messages: string[] = [];
  for (const approval of approvals) {
    const key = `approval:${approval.request_id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    messages.push(`Approval: ${approval.summary}`);
  }
  for (const question of questions) {
    const key = `question:${question.request_id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const first = question.questions[0]?.question ?? "A harness needs an answer.";
    messages.push(`Question: ${first}`);
  }
  if (!hidden) return 0;
  messages.forEach((message, index) => {
    api.create(`baton-${Date.now()}-${index}`, {
      type: "basic",
      iconUrl,
      title: "Baton needs input",
      message,
      priority: 1,
    });
  });
  return messages.length;
}

/// True when the workspace tab is not the active tab of a focused, visible
/// window. Chrome does not reliably update document.hidden or focus for
/// extension tabs, so the window state is the source of truth.
export async function workspaceInBackground(
  tabs: typeof chrome.tabs,
  windows: typeof chrome.windows,
): Promise<boolean> {
  const tab = await tabs.getCurrent();
  if (!tab) return false;
  if (!tab.active) return true;
  if (tab.windowId === undefined) return false;
  const window = await windows.get(tab.windowId);
  return !window.focused || window.state === "minimized";
}
