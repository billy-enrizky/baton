import { describe, expect, it } from "bun:test";
import {
  INITIAL_BRANCH_SWITCH,
  beginBranchSwitch,
  branchSwitchDone,
  branchSwitchFailed,
  branchSwitchPayload,
  branchSwitchView,
  clearBranchSwitchFailure,
  isBranchSwitchCurrent,
  resetBranchSwitch,
  type BranchSwitchPayload,
  type BranchSwitchState,
} from "../src/workspace/branchSwitch";
import type { BranchRow } from "../src/workspace/branchModel";

const MAIN: BranchSwitchPayload = { branch: "main", create: false, startPoint: null };
const FEATURE: BranchSwitchPayload = {
  branch: "feature/x",
  create: true,
  startPoint: "origin/feature/x",
};

const localMain: BranchRow = {
  kind: "local",
  name: "main",
  current: false,
  upstream: "origin/main",
  committedAt: null,
};

describe("branch switch model", () => {
  it("starts idle with no spinner, error, or retry", () => {
    expect(branchSwitchView(INITIAL_BRANCH_SWITCH)).toEqual({
      busy: false,
      error: null,
      retry: null,
    });
  });

  it("maps a local row to a plain switch payload", () => {
    expect(branchSwitchPayload(localMain)).toEqual({
      branch: "main",
      create: false,
      startPoint: null,
    });
  });

  it("maps a remote row to a local create with its start point", () => {
    expect(
      branchSwitchPayload({
        kind: "remote",
        name: "origin/feature/x",
        localName: "feature/x",
        committedAt: null,
      }),
    ).toEqual(FEATURE);
  });

  it("maps a create row to a new branch at HEAD", () => {
    expect(branchSwitchPayload({ kind: "create", name: "new-branch" })).toEqual({
      branch: "new-branch",
      create: true,
      startPoint: null,
    });
  });

  it("gives the current local row no switch payload", () => {
    expect(branchSwitchPayload({ ...localMain, current: true })).toBeNull();
  });

  it("starts one switch and clears the previous failure", () => {
    const failed = branchSwitchFailed(
      beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN).state,
      1,
      "timeout",
    );
    expect(branchSwitchView(failed).error).toBe("timeout");
    const retry = beginBranchSwitch(failed, FEATURE);
    expect(retry.started).toBe(true);
    expect(retry.requestId).toBe(2);
    expect(branchSwitchView(retry.state)).toEqual({
      busy: true,
      error: null,
      retry: null,
    });
    expect(retry.state.pending?.payload).toEqual(FEATURE);
  });

  it("drops a repeat select while a switch is in flight", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const repeat = beginBranchSwitch(first.state, FEATURE);
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(first.state.pending?.payload).toEqual(MAIN);
  });

  it("settles a switch only for its own request id", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    expect(isBranchSwitchCurrent(first.state, first.requestId!)).toBe(true);
    expect(isBranchSwitchCurrent(first.state, first.requestId! + 1)).toBe(false);
    expect(isBranchSwitchCurrent(INITIAL_BRANCH_SWITCH, 1)).toBe(false);
  });

  it("clears the spinner on success and shows no failure", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const done = branchSwitchDone(first.state, first.requestId!);
    expect(branchSwitchView(done)).toEqual({ busy: false, error: null, retry: null });
  });

  it("clears the spinner on failure and keeps the payload for Try again", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, FEATURE);
    const failed = branchSwitchFailed(first.state, first.requestId!, "timeout");
    expect(branchSwitchView(failed)).toEqual({
      busy: false,
      error: "timeout",
      retry: FEATURE,
    });
    expect(failed.failure?.payload).toEqual(FEATURE);
  });

  it("drops a stale success without clearing a newer pending switch", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const reset = resetBranchSwitch(first.state);
    const second = beginBranchSwitch(reset, FEATURE);
    const stale = branchSwitchDone(second.state, first.requestId!);
    expect(stale).toBe(second.state);
    expect(isBranchSwitchCurrent(stale, second.requestId!)).toBe(true);
    expect(branchSwitchView(stale).busy).toBe(true);
  });

  it("drops a stale failure without setting an error on a newer switch", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const reset = resetBranchSwitch(first.state);
    const second = beginBranchSwitch(reset, FEATURE);
    const stale = branchSwitchFailed(second.state, first.requestId!, "stale timeout");
    expect(stale).toBe(second.state);
    expect(branchSwitchView(stale).error).toBeNull();
    expect(branchSwitchView(stale).busy).toBe(true);
  });

  it("a stale reply after a reset changes nothing", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const reset = resetBranchSwitch(first.state);
    expect(branchSwitchDone(reset, first.requestId!)).toBe(reset);
    expect(branchSwitchFailed(reset, first.requestId!, "late")).toBe(reset);
    expect(branchSwitchView(reset)).toEqual({ busy: false, error: null, retry: null });
  });

  it("clears only the failure when the picker reopens", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const failed = branchSwitchFailed(first.state, first.requestId!, "timeout");
    const cleared = clearBranchSwitchFailure(failed);
    expect(branchSwitchView(cleared)).toEqual({ busy: false, error: null, retry: null });
    expect(cleared.seq).toBe(failed.seq);
    expect(clearBranchSwitchFailure(cleared)).toBe(cleared);
  });

  it("a reset keeps the request id counter monotonic", () => {
    const first = beginBranchSwitch(INITIAL_BRANCH_SWITCH, MAIN);
    const failed = branchSwitchFailed(first.state, first.requestId!, "timeout");
    const reset = resetBranchSwitch(failed);
    expect(reset).toEqual({ seq: first.requestId!, pending: null, failure: null });
    const next = beginBranchSwitch(reset, FEATURE);
    expect(next.requestId).toBe(first.requestId! + 1);
  });

  it("reset leaves a clean picker alone", () => {
    expect(resetBranchSwitch(INITIAL_BRANCH_SWITCH)).toBe(INITIAL_BRANCH_SWITCH);
  });

  it("ignores replies for a request that never started", () => {
    expect(branchSwitchDone(INITIAL_BRANCH_SWITCH, 1)).toBe(INITIAL_BRANCH_SWITCH);
    expect(branchSwitchFailed(INITIAL_BRANCH_SWITCH, 1, "late")).toBe(
      INITIAL_BRANCH_SWITCH,
    );
  });

  it("holds the model invariants across selects, replies, failures, retries, and resets", () => {
    let state: BranchSwitchState = INITIAL_BRANCH_SWITCH;
    const assertView = () => {
      const view = branchSwitchView(state);
      if (view.busy) expect(state.pending).not.toBeNull();
      else expect(state.pending).toBeNull();
      if (view.error !== null) {
        expect(state.failure?.message).toBe(view.error);
        expect(view.retry).toEqual(state.failure?.payload ?? null);
      } else {
        expect(view.retry).toBeNull();
      }
    };

    const first = beginBranchSwitch(state, MAIN);
    state = first.state;
    assertView();
    const repeat = beginBranchSwitch(state, FEATURE);
    expect(repeat.started).toBe(false);
    assertView();
    state = branchSwitchFailed(state, first.requestId!, "timeout");
    assertView();
    const retry = beginBranchSwitch(state, branchSwitchView(state).retry!);
    state = retry.state;
    assertView();
    expect(retry.state.pending?.payload).toEqual(MAIN);
    const reset = resetBranchSwitch(state);
    state = reset;
    assertView();
    expect(branchSwitchDone(state, retry.requestId!)).toBe(reset);
    const second = beginBranchSwitch(state, FEATURE);
    state = second.state;
    assertView();
    state = branchSwitchDone(state, second.requestId!);
    assertView();
    expect(branchSwitchView(state)).toEqual({ busy: false, error: null, retry: null });
  });
});
