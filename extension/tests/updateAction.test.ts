import { describe, expect, test } from "bun:test";
import {
  INITIAL_UPDATE_ACTION,
  beginUpdateApply,
  isUpdateCurrent,
  updateApplyDone,
  updateApplyFailed,
  updateView,
} from "../src/workspace/updateAction";

const appliedMessage = "Baton Helper updated. Restart Baton to use the new version.";

describe("helper update row state machine", () => {
  test("starts idle with no notice, error, or spinner", () => {
    expect(updateView(INITIAL_UPDATE_ACTION)).toEqual({
      busy: false,
      notice: null,
      error: null,
    });
    expect(isUpdateCurrent(INITIAL_UPDATE_ACTION, 1)).toBe(false);
  });

  test("starts one apply run with a spinner and clears the previous notice", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    expect(run.started).toBe(true);
    expect(run.requestId).toBe(1);
    expect(run.state.phase).toBe("applying");
    expect(updateView(run.state)).toEqual({ busy: true, notice: null, error: null });
    expect(isUpdateCurrent(run.state, 1)).toBe(true);
  });

  test("drops a repeat click while the apply is in flight", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const again = beginUpdateApply(run.state);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(run.state);
  });

  test("a successful apply shows the applied message and clears the spinner", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const done = updateApplyDone(run.state, run.requestId!, appliedMessage);
    expect(done.phase).toBe("applied");
    expect(done.notice).toBe(appliedMessage);
    expect(done.error).toBeNull();
    expect(updateView(done)).toEqual({
      busy: false,
      notice: appliedMessage,
      error: null,
    });
    expect(isUpdateCurrent(done, run.requestId!)).toBe(false);
  });

  test("a failed apply keeps the original message and error for retry", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const failed = updateApplyFailed(
      run.state,
      run.requestId!,
      "Baton Helper is not responding.",
    );
    expect(failed.phase).toBe("error");
    expect(failed.notice).toBe("Baton Helper is not responding.");
    expect(failed.error).toBe("Baton Helper is not responding.");
    expect(updateView(failed)).toEqual({
      busy: false,
      notice: "Baton Helper is not responding.",
      error: "Baton Helper is not responding.",
    });
    expect(isUpdateCurrent(failed, run.requestId!)).toBe(false);
  });

  test("a reply for an older run is ignored once a retry has started", () => {
    const first = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const failed = updateApplyFailed(first.state, first.requestId!, "Error: native host timed out");
    const retry = beginUpdateApply(failed);
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(retry.state.phase).toBe("applying");
    expect(retry.state.notice).toBeNull();
    expect(retry.state.error).toBeNull();
    expect(isUpdateCurrent(retry.state, first.requestId!)).toBe(false);
    expect(isUpdateCurrent(retry.state, retry.requestId!)).toBe(true);
    expect(updateApplyDone(retry.state, first.requestId!, "late")).toBe(retry.state);
    expect(updateApplyFailed(retry.state, first.requestId!, "late")).toBe(retry.state);
  });

  test("stale replies never paint over the applied state", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const done = updateApplyDone(run.state, run.requestId!, appliedMessage);
    expect(updateApplyDone(done, run.requestId!, "late")).toBe(done);
    expect(updateApplyFailed(done, run.requestId!, "late")).toBe(done);
    expect(updateApplyDone(INITIAL_UPDATE_ACTION, 1, "late")).toBe(INITIAL_UPDATE_ACTION);
    expect(updateApplyFailed(INITIAL_UPDATE_ACTION, 1, "late")).toBe(INITIAL_UPDATE_ACTION);
  });

  test("a retry after the applied message starts a new run and clears it", () => {
    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const done = updateApplyDone(run.state, run.requestId!, appliedMessage);
    const again = beginUpdateApply(done);
    expect(again.started).toBe(true);
    expect(again.requestId).toBe(2);
    expect(again.state.phase).toBe("applying");
    expect(again.state.notice).toBeNull();
  });

  test("the boot auto-apply starts only when no manual run moved the request id", () => {
    const auto = beginUpdateApply(INITIAL_UPDATE_ACTION, 0);
    expect(auto.started).toBe(true);
    expect(auto.requestId).toBe(1);

    const run = beginUpdateApply(INITIAL_UPDATE_ACTION);
    const done = updateApplyDone(run.state, run.requestId!, appliedMessage);
    const late = beginUpdateApply(done, 0);
    expect(late.started).toBe(false);
    expect(late.requestId).toBeNull();
    expect(late.state).toBe(done);

    const failed = updateApplyFailed(run.state, run.requestId!, "Baton Helper is not responding.");
    const lateFail = beginUpdateApply(failed, 0);
    expect(lateFail.started).toBe(false);
    expect(lateFail.state).toBe(failed);

    const applied = beginUpdateApply(done, done.requestId);
    expect(applied.started).toBe(true);
    expect(applied.requestId).toBe(2);
  });
});
