import { describe, expect, test } from "bun:test";
import {
  notifyNewInteractions,
  workspaceInBackground,
} from "../src/workspace/notifications";

describe("interaction notifications", () => {
  test("notifies once for new approvals and questions only while hidden", () => {
    const calls: { id: string; message: string }[] = [];
    const api = {
      create: (id: string, options: { message: string }) => {
        calls.push({ id, message: options.message });
      },
    };
    const seen = new Set<string>();
    const approvals = [{ request_id: "a1", summary: "Run a command" }];
    const questions = [{ request_id: "q1", questions: [{ question: "Pick one" }] }];
    expect(notifyNewInteractions(api, "icon.png", seen, approvals, questions, true)).toBe(2);
    expect(calls.map((call) => call.message)).toEqual([
      "Approval: Run a command",
      "Question: Pick one",
    ]);
    expect(notifyNewInteractions(api, "icon.png", seen, approvals, questions, true)).toBe(0);
    const next = [{ request_id: "a2", summary: "Write a file" }];
    expect(notifyNewInteractions(api, "icon.png", seen, next, [], false)).toBe(0);
    expect(calls).toHaveLength(2);
    expect(notifyNewInteractions(api, "icon.png", seen, next, [], true)).toBe(0);
    expect(notifyNewInteractions(api, "icon.png", seen, [], [], true)).toBe(0);
    expect(notifyNewInteractions(api, "icon.png", seen, approvals, [], true)).toBe(1);
    expect(calls).toHaveLength(3);
  });

  test("treats a minimized or unfocused workspace window as background", async () => {
    const active = {
      getCurrent: async () => ({ active: true, windowId: 7 }),
    } as unknown as typeof chrome.tabs;
    const focused = {
      get: async () => ({ focused: true, state: "normal" }),
    } as unknown as typeof chrome.windows;
    const minimized = {
      get: async () => ({ focused: false, state: "minimized" }),
    } as unknown as typeof chrome.windows;
    expect(await workspaceInBackground(active, focused)).toBe(false);
    expect(await workspaceInBackground(active, minimized)).toBe(true);
  });
});
