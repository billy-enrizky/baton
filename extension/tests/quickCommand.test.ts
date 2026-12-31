import { describe, expect, it } from "bun:test";
import {
  INITIAL_QUICK_COMMAND,
  beginQuickCommand,
  isQuickCommandCurrent,
  quickCommandDone,
  quickCommandFailed,
  quickCommandRow,
  type QuickCommandState,
} from "../src/workspace/quickCommand";

const IDLE = { busy: false, failure: null };
const A = "cmd-a";
const B = "cmd-b";

function started(state: QuickCommandState, id: string, command: string) {
  const begin = beginQuickCommand(state, id, command);
  expect(begin.started).toBe(true);
  return { state: begin.state, requestId: begin.requestId as number };
}

describe("quick command model", () => {
  it("starts with every saved command idle", () => {
    expect(quickCommandRow(INITIAL_QUICK_COMMAND, A)).toEqual(IDLE);
    expect(quickCommandRow(INITIAL_QUICK_COMMAND, B)).toEqual(IDLE);
  });

  it("starts a run for one command only", () => {
    const { state, requestId } = started(INITIAL_QUICK_COMMAND, A, "echo one");
    expect(requestId).toBe(1);
    expect(quickCommandRow(state, A).busy).toBe(true);
    expect(quickCommandRow(state, B).busy).toBe(false);
    expect(state.pending["cmd:cmd-a"]?.command).toBe("echo one");
  });

  it("drops a repeat click on the command that is already running", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const repeat = beginQuickCommand(first.state, A, "echo one");
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(isQuickCommandCurrent(first.state, A, first.requestId)).toBe(true);
  });

  it("lets another command run while the first command is running", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const second = started(first.state, B, "echo two");
    expect(second.requestId).not.toBe(first.requestId);
    expect(quickCommandRow(second.state, A).busy).toBe(true);
    expect(quickCommandRow(second.state, B).busy).toBe(true);
  });

  it("done clears that command's spinner only", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const second = started(first.state, B, "echo two");
    const done = quickCommandDone(second.state, A, first.requestId);
    expect(quickCommandRow(done, A)).toEqual(IDLE);
    expect(quickCommandRow(done, B).busy).toBe(true);
  });

  it("done with a stale request id changes nothing", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    expect(quickCommandDone(first.state, A, first.requestId + 1)).toBe(first.state);
  });

  it("fail clears that command's spinner and shows the error on that command only", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const second = started(first.state, B, "echo two");
    const failed = quickCommandFailed(second.state, A, first.requestId, "echo one", "Error: nope");
    expect(quickCommandRow(failed, A)).toEqual({
      busy: false,
      failure: { id: A, command: "echo one", message: "Error: nope" },
    });
    expect(quickCommandRow(failed, B)).toEqual({ busy: true, failure: null });
  });

  it("fail with a stale request id changes nothing", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    expect(
      quickCommandFailed(first.state, A, first.requestId + 1, "echo one", "Error: nope"),
    ).toBe(first.state);
  });

  it("a failure remembers the exact command for Try again", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo the exact command");
    const failed = quickCommandFailed(
      first.state,
      A,
      first.requestId,
      "echo the exact command",
      "the terminal did not open a PTY",
    );
    expect(quickCommandRow(failed, A).failure?.command).toBe("echo the exact command");
  });

  it("retrying after a failure clears that command's own error", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const failed = quickCommandFailed(first.state, A, first.requestId, "echo one", "Error: nope");
    const retry = started(failed, A, "echo one");
    expect(quickCommandRow(retry.state, A)).toEqual({ busy: true, failure: null });
  });

  it("starting one command keeps the other command's failure", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const failed = quickCommandFailed(first.state, A, first.requestId, "echo one", "Error: nope");
    const second = started(failed, B, "echo two");
    expect(quickCommandRow(second.state, A).failure).toEqual({
      id: A,
      command: "echo one",
      message: "Error: nope",
    });
    expect(quickCommandRow(second.state, B).busy).toBe(true);
  });

  it("another command's success keeps this command's failure until it runs again", () => {
    const first = started(INITIAL_QUICK_COMMAND, A, "echo one");
    const failed = quickCommandFailed(
      first.state,
      A,
      first.requestId,
      "echo one",
      "Error: native host timed out (pty-write)",
    );
    const second = started(failed, B, "echo two");
    const done = quickCommandDone(second.state, B, second.requestId);
    expect(quickCommandRow(done, A).failure).toEqual({
      id: A,
      command: "echo one",
      message: "Error: native host timed out (pty-write)",
    });
    expect(quickCommandRow(done, B)).toEqual(IDLE);
  });
});
