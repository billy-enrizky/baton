import { describe, expect, it } from "bun:test";
import {
  INITIAL_MCP_ACTION,
  beginMcpAction,
  clearMcpActionNotice,
  closeMcpAction,
  isMcpActionCurrent,
  mcpActionDone,
  mcpActionFailed,
  mcpActionView,
  openMcpAction,
  type McpActionState,
} from "../src/workspace/mcpAction";

const IDLE = {
  formOpen: false,
  busy: false,
  notice: null,
  failure: null,
};

const ALL = ["claude", "codex", "opencode"] as const;
const SOME = ["claude"] as const;

function started(
  state: McpActionState,
  kind: "sync" | "restore",
  harnesses: readonly ("claude" | "codex" | "opencode")[] = ALL,
) {
  const begin = beginMcpAction(state, kind, [...harnesses]);
  expect(begin.started).toBe(true);
  return { state: begin.state, requestId: begin.requestId as number };
}

describe("MCP action model", () => {
  it("starts with both actions idle from a fresh state", () => {
    expect(mcpActionView(INITIAL_MCP_ACTION, "sync")).toEqual(IDLE);
    expect(mcpActionView(INITIAL_MCP_ACTION, "restore")).toEqual(IDLE);
  });

  it("opens a form only for the clicked action", () => {
    const synced = openMcpAction(INITIAL_MCP_ACTION, "sync");
    expect(mcpActionView(synced, "sync").formOpen).toBe(true);
    expect(mcpActionView(synced, "restore").formOpen).toBe(false);
    const both = openMcpAction(synced, "restore");
    expect(mcpActionView(both, "sync").formOpen).toBe(true);
    expect(mcpActionView(both, "restore").formOpen).toBe(true);
  });

  it("opening an open form or a working action is a no-op", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    expect(openMcpAction(open, "sync")).toBe(open);
    const { state } = started(open, "sync");
    expect(openMcpAction(state, "sync")).toBe(state);
  });

  it("begin starts a request for its action with the selected harnesses", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state, requestId } = started(open, "sync", SOME);
    expect(requestId).toBe(1);
    expect(mcpActionView(state, "sync").busy).toBe(true);
    expect(state.pending.sync?.harnesses).toEqual(["claude"]);
    expect(mcpActionView(state, "restore").busy).toBe(false);
  });

  it("drops a repeat begin on the action that is already working", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state, requestId } = started(open, "sync");
    const repeat = beginMcpAction(state, "sync", [...ALL]);
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(state);
    expect(isMcpActionCurrent(state, "sync", requestId)).toBe(true);
  });

  it("lets the other action open and run while the first is in flight", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const first = started(open, "sync");
    const restore = openMcpAction(first.state, "restore");
    expect(mcpActionView(restore, "sync").busy).toBe(true);
    expect(mcpActionView(restore, "restore").formOpen).toBe(true);
    const second = started(restore, "restore");
    expect(second.requestId).not.toBe(first.requestId);
    expect(mcpActionView(second.state, "sync").busy).toBe(true);
    expect(mcpActionView(second.state, "restore").busy).toBe(true);
  });

  it("done for the current request clears the spinner, closes the form, and keeps a notice", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state, requestId } = started(open, "sync");
    const done = mcpActionDone(state, "sync", requestId, {
      tone: "ok",
      message: "Synced 3 servers",
    });
    expect(mcpActionView(done, "sync")).toEqual({
      formOpen: false,
      busy: false,
      notice: { tone: "ok", message: "Synced 3 servers" },
      failure: null,
    });
  });

  it("done with a stale request id changes nothing", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state, requestId } = started(open, "sync");
    const done = mcpActionDone(state, "sync", requestId + 1, {
      tone: "ok",
      message: "stale",
    });
    expect(done).toBe(state);
  });

  it("a failure clears the spinner, keeps the form open, and keeps the exact harnesses for Try again", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "restore");
    const { state, requestId } = started(open, "restore", SOME);
    const failed = mcpActionFailed(
      state,
      "restore",
      requestId,
      "Error: native host timed out (mcp-restore)",
      [...SOME],
    );
    expect(mcpActionView(failed, "restore")).toEqual({
      formOpen: true,
      busy: false,
      notice: null,
      failure: {
        message: "Error: native host timed out (mcp-restore)",
        harnesses: ["claude"],
      },
    });
  });

  it("a failure with a stale request id changes nothing", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "restore");
    const { state, requestId } = started(open, "restore");
    const failed = mcpActionFailed(state, "restore", requestId + 1, "stale", [...ALL]);
    expect(failed).toBe(state);
  });

  it("keeps a failure on its own action when the other action begins and succeeds", () => {
    const openSync = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const first = started(openSync, "sync");
    const failed = mcpActionFailed(first.state, "sync", first.requestId, "boom", [...ALL]);
    expect(mcpActionView(failed, "sync").failure?.message).toBe("boom");
    const openRestore = openMcpAction(failed, "restore");
    const second = started(openRestore, "restore");
    const done = mcpActionDone(second.state, "restore", second.requestId, {
      tone: "ok",
      message: "Restored",
    });
    expect(mcpActionView(done, "sync").failure?.message).toBe("boom");
    expect(mcpActionView(done, "restore").notice?.message).toBe("Restored");
  });

  it("begin clears its own previous failure and notice", () => {
    const openSync = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const first = started(openSync, "sync");
    const failed = mcpActionFailed(first.state, "sync", first.requestId, "boom", [...ALL]);
    const retried = started(failed, "sync", SOME);
    expect(mcpActionView(retried.state, "sync")).toEqual({
      formOpen: true,
      busy: true,
      notice: null,
      failure: null,
    });
  });

  it("ignores Cancel while the action is working", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state } = started(open, "sync");
    expect(closeMcpAction(state, "sync")).toBe(state);
    expect(mcpActionView(state, "sync").formOpen).toBe(true);
  });

  it("closes an idle form and clears its notice and failure", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state, requestId } = started(open, "sync");
    const done = mcpActionDone(state, "sync", requestId, { tone: "ok", message: "ok" });
    const closed = closeMcpAction(done, "sync");
    expect(mcpActionView(closed, "sync")).toEqual(IDLE);
  });

  it("clearNotice removes only that action's notice and failure", () => {
    const openSync = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const first = started(openSync, "sync");
    const failed = mcpActionFailed(first.state, "sync", first.requestId, "boom", [...ALL]);
    const openRestore = openMcpAction(failed, "restore");
    const second = started(openRestore, "restore");
    const done = mcpActionDone(second.state, "restore", second.requestId, {
      tone: "error",
      message: "partial",
    });
    const cleared = clearMcpActionNotice(done, "restore");
    expect(mcpActionView(cleared, "restore").notice).toBeNull();
    expect(mcpActionView(cleared, "sync").failure?.message).toBe("boom");
    const clearedSync = clearMcpActionNotice(cleared, "sync");
    expect(mcpActionView(clearedSync, "sync")).toEqual({ ...IDLE, formOpen: true });
  });

  it("clearNotice while working is a no-op", () => {
    const open = openMcpAction(INITIAL_MCP_ACTION, "sync");
    const { state } = started(open, "sync");
    expect(clearMcpActionNotice(state, "sync")).toBe(state);
  });
});
