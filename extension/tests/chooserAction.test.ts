import { describe, expect, test } from "bun:test";
import {
  INITIAL_CHOOSER_ACTION,
  beginChooserAction,
  chooserActionDone,
  chooserActionFailed,
  chooserActionView,
  clearChooserActionError,
  isChooserActionCurrent,
  resetChooserAction,
} from "../src/workspace/chooserAction";

describe("project chooser action state machine", () => {
  test("starts idle with no busy control, spinner, or error", () => {
    expect(chooserActionView(INITIAL_CHOOSER_ACTION)).toEqual({
      busy: false,
      running: null,
      error: null,
      picking: false,
    });
    expect(isChooserActionCurrent(INITIAL_CHOOSER_ACTION, 1)).toBe(false);
  });

  test("starts one open action with a monotonic id and a busy view", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    expect(run.started).toBe(true);
    expect(run.requestId).toBe(1);
    expect(run.state.phase).toBe("running");
    expect(run.state.action).toBe("open");
    expect(chooserActionView(run.state)).toEqual({
      busy: true,
      running: "open",
      error: null,
      picking: false,
    });
    expect(isChooserActionCurrent(run.state, 1)).toBe(true);
  });

  test("only the pick action reports picking", () => {
    const pick = beginChooserAction(INITIAL_CHOOSER_ACTION, "pick");
    expect(chooserActionView(pick.state)).toEqual({
      busy: true,
      running: "pick",
      error: null,
      picking: true,
    });
    const scratch = beginChooserAction(INITIAL_CHOOSER_ACTION, "scratch");
    expect(chooserActionView(scratch.state).picking).toBe(false);
  });

  test("drops a click on any other chooser control while one action is in flight", () => {
    const open = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    for (const kind of ["open", "scratch", "pick"] as const) {
      const dropped = beginChooserAction(open.state, kind);
      expect(dropped.started).toBe(false);
      expect(dropped.requestId).toBeNull();
      expect(dropped.state).toBe(open.state);
    }
    expect(isChooserActionCurrent(open.state, 1)).toBe(true);
  });

  test("the newest action finishing clears the busy view and keeps the id", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    const done = chooserActionDone(run.state, run.requestId!);
    expect(done.phase).toBe("idle");
    expect(done.action).toBeNull();
    expect(done.detail).toBeNull();
    expect(done.requestId).toBe(1);
    expect(chooserActionView(done).busy).toBe(false);
    expect(isChooserActionCurrent(done, 1)).toBe(false);
  });

  test("a failed action keeps its kind and plain detail with idle controls for one retry", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "scratch");
    const failed = chooserActionFailed(
      run.state,
      run.requestId!,
      "Could not create the workspace.",
    );
    expect(failed.phase).toBe("error");
    expect(failed.action).toBe("scratch");
    expect(failed.detail).toBe("Could not create the workspace.");
    expect(chooserActionView(failed)).toEqual({
      busy: false,
      running: null,
      error: "Could not create the workspace.",
      picking: false,
    });
    expect(isChooserActionCurrent(failed, 1)).toBe(false);
  });

  test("a retry from error starts a newer action and clears the old error", () => {
    const first = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    const failed = chooserActionFailed(first.state, first.requestId!, "Open failed.");
    const retry = beginChooserAction(failed, "open");
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(retry.state.phase).toBe("running");
    expect(retry.state.detail).toBeNull();
    expect(chooserActionView(retry.state).error).toBeNull();
    expect(isChooserActionCurrent(retry.state, 1)).toBe(false);
    expect(isChooserActionCurrent(retry.state, 2)).toBe(true);
  });

  test("editing the folder clears the failed action without moving the id", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    const failed = chooserActionFailed(run.state, run.requestId!, "Open failed.");
    const cleared = clearChooserActionError(failed);
    expect(cleared).toEqual({
      phase: "idle",
      action: null,
      requestId: 1,
      detail: null,
    });
    expect(clearChooserActionError(cleared)).toBe(cleared);
    const running = beginChooserAction(INITIAL_CHOOSER_ACTION, "pick");
    expect(clearChooserActionError(running.state)).toBe(running.state);
  });

  test("a stale done or failure for an earlier action changes nothing", () => {
    const first = beginChooserAction(INITIAL_CHOOSER_ACTION, "open");
    const failed = chooserActionFailed(first.state, first.requestId!, "Open failed.");
    const retry = beginChooserAction(failed, "pick");
    expect(chooserActionDone(retry.state, first.requestId!)).toBe(retry.state);
    expect(chooserActionFailed(retry.state, first.requestId!, "stale")).toBe(
      retry.state,
    );
    expect(isChooserActionCurrent(retry.state, first.requestId!)).toBe(false);
  });

  test("leaving the chooser invalidates the in-flight action so a late reply paints nothing", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "pick");
    const reset = resetChooserAction(run.state);
    expect(reset).toEqual({
      phase: "idle",
      action: null,
      requestId: 2,
      detail: null,
    });
    expect(isChooserActionCurrent(reset, run.requestId!)).toBe(false);
    expect(chooserActionDone(reset, run.requestId!)).toBe(reset);
    expect(chooserActionFailed(reset, run.requestId!, "late")).toBe(reset);
    expect(resetChooserAction(reset)).toBe(reset);
  });

  test("leaving the chooser after a failure drops the error", () => {
    const run = beginChooserAction(INITIAL_CHOOSER_ACTION, "pick");
    const failed = chooserActionFailed(run.state, run.requestId!, "Picker failed.");
    const reset = resetChooserAction(failed);
    expect(reset.phase).toBe("idle");
    expect(reset.detail).toBeNull();
    expect(reset.requestId).toBeGreaterThan(run.requestId!);
  });
});
