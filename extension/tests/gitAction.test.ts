import { describe, expect, it } from "bun:test";
import {
  INITIAL_GIT_ACTION,
  beginGitAction,
  clearGitActionTransportErrors,
  closeGitAction,
  editGitAction,
  gitActionDone,
  gitActionFailed,
  gitActionNoticeText,
  gitActionRetryPayload,
  gitActionView,
  isGitActionCurrent,
  openGitAction,
  type GitActionPayload,
  type GitActionState,
} from "../src/workspace/gitAction";

const COMMIT: GitActionPayload = { kind: "commit", message: "ship it", mode: "all" };
const PUSH: GitActionPayload = { kind: "push", remote: "origin" };
const PR = { kind: "pr-create", title: "Add the slice" } as const;
const REVIEW = { kind: "pr-review", action: "approve", body: "looks good" } as const;
const MERGE = { kind: "pr-merge", method: "squash" } as const;

function started(state: GitActionState, payload: GitActionPayload) {
  const begin = beginGitAction(state, payload);
  expect(begin.started).toBe(true);
  return { state: begin.state, requestId: begin.requestId as number };
}

describe("git workflow action model", () => {
  it("starts idle with every form closed", () => {
    expect(gitActionView(INITIAL_GIT_ACTION, "commit")).toEqual({
      formOpen: false,
      busy: false,
      notice: null,
      failure: null,
    });
    expect(gitActionView(INITIAL_GIT_ACTION, "push").formOpen).toBe(false);
    expect(gitActionView(INITIAL_GIT_ACTION, "pr-create").formOpen).toBe(false);
    expect(gitActionView(INITIAL_GIT_ACTION, "pr-review").formOpen).toBe(false);
    expect(gitActionView(INITIAL_GIT_ACTION, "pr-merge").formOpen).toBe(false);
  });

  it("opens one action's form without opening the others", () => {
    const state = openGitAction(INITIAL_GIT_ACTION, "commit");
    expect(gitActionView(state, "commit").formOpen).toBe(true);
    expect(gitActionView(state, "push").formOpen).toBe(false);
    expect(openGitAction(state, "commit")).toBe(state);
  });

  it("open clears that action's previous notice", () => {
    const first = started(INITIAL_GIT_ACTION, COMMIT);
    const done = gitActionDone(first.state, "commit", first.requestId, {
      kind: "text",
      message: "Committed 1234567 on main (1 file)",
    });
    expect(gitActionView(done, "commit").notice).not.toBeNull();
    const reopened = openGitAction(done, "commit");
    expect(gitActionView(reopened, "commit").notice).toBeNull();
    expect(gitActionView(reopened, "commit").formOpen).toBe(true);
  });

  it("closes only that action's form and clears its notice and failure", () => {
    const a = started(INITIAL_GIT_ACTION, COMMIT);
    const b = started(a.state, PUSH);
    const withNotice = gitActionDone(
      b.state,
      "push",
      b.requestId,
      { kind: "text", message: "Pushed main to origin/main" },
    );
    const closed = closeGitAction(withNotice, "push");
    expect(gitActionView(closed, "push")).toEqual({
      formOpen: false,
      busy: false,
      notice: null,
      failure: null,
    });
    expect(gitActionView(closed, "commit").busy).toBe(true);
  });

  it("ignores Cancel while the action is working", () => {
    const state = openGitAction(INITIAL_GIT_ACTION, "commit");
    const begin = beginGitAction(state, COMMIT);
    expect(closeGitAction(begin.state, "commit")).toBe(begin.state);
    expect(gitActionView(begin.state, "commit").formOpen).toBe(true);
    expect(gitActionView(begin.state, "commit").busy).toBe(true);
  });

  it("edit closes the form and clears the notice and failure", () => {
    const first = started(INITIAL_GIT_ACTION, COMMIT);
    const failed = gitActionFailed(first.state, "commit", first.requestId, "boom");
    const edited = editGitAction(failed, "commit");
    expect(gitActionView(edited, "commit")).toEqual({
      formOpen: false,
      busy: false,
      notice: null,
      failure: null,
    });
    expect(editGitAction(edited, "commit")).toBe(edited);
  });

  it("ignores edit while the action is working", () => {
    const begin = beginGitAction(openGitAction(INITIAL_GIT_ACTION, "commit"), COMMIT);
    expect(editGitAction(begin.state, "commit")).toBe(begin.state);
  });

  it("drops a repeat confirm on an action that is already working", () => {
    const first = started(INITIAL_GIT_ACTION, COMMIT);
    const repeat = beginGitAction(first.state, COMMIT);
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(isGitActionCurrent(first.state, "commit", first.requestId)).toBe(true);
  });

  it("lets another action run while the first is working", () => {
    const a = started(INITIAL_GIT_ACTION, COMMIT);
    const b = started(a.state, PUSH);
    expect(b.requestId).not.toBe(a.requestId);
    expect(gitActionView(b.state, "commit").busy).toBe(true);
    expect(gitActionView(b.state, "push").busy).toBe(true);
  });

  it("begin clears its own notice and failure", () => {
    const a = started(INITIAL_GIT_ACTION, PUSH);
    const failed = gitActionFailed(a.state, "push", a.requestId, "boom");
    const retried = started(failed, PUSH);
    expect(gitActionView(retried.state, "push").failure).toBeNull();
  });

  it("done clears the spinner, closes the form, and shows the notice for that action only", () => {
    const a = started(INITIAL_GIT_ACTION, COMMIT);
    const b = started(a.state, PUSH);
    const done = gitActionDone(b.state, "commit", a.requestId, {
      kind: "text",
      message: "Committed 1234567 on main (1 file)",
    });
    expect(gitActionView(done, "commit")).toEqual({
      formOpen: false,
      busy: false,
      notice: {
        kind: "text",
        message: "Committed 1234567 on main (1 file)",
      },
      failure: null,
    });
    expect(gitActionView(done, "push").busy).toBe(true);
  });

  it("done carries the created pull request result", () => {
    const a = started(INITIAL_GIT_ACTION, PR);
    const result = {
      url: "https://github.com/o/r/pull/7",
      number: 7,
      title: "Add the slice",
      branch: "feat/slice",
      base: "main",
      forge: "github" as const,
    };
    const done = gitActionDone(a.state, "pr-create", a.requestId, {
      kind: "pr",
      result,
    });
    const view = gitActionView(done, "pr-create");
    expect(view.notice).toEqual({ kind: "pr", result });
    expect(gitActionNoticeText(view)).toBeNull();
  });

  it("done for a stale request id changes nothing", () => {
    const a = started(INITIAL_GIT_ACTION, COMMIT);
    expect(
      gitActionDone(a.state, "commit", a.requestId + 1, { kind: "text", message: "old" }),
    ).toBe(a.state);
  });

  it("failed clears the spinner, keeps the form open, and records the exact payload", () => {
    const opened = openGitAction(INITIAL_GIT_ACTION, "pr-review");
    const a = started(opened, REVIEW);
    const failed = gitActionFailed(a.state, "pr-review", a.requestId, "boom");
    const view = gitActionView(failed, "pr-review");
    expect(view.busy).toBe(false);
    expect(view.formOpen).toBe(true);
    expect(view.failure).toEqual({ payload: REVIEW, message: "boom" });
    expect(gitActionRetryPayload(failed, "pr-review")).toEqual(REVIEW);
  });

  it("failed for a stale request id changes nothing", () => {
    const a = started(INITIAL_GIT_ACTION, COMMIT);
    expect(gitActionFailed(a.state, "commit", a.requestId + 1, "old")).toBe(a.state);
  });

  it("a failure on one action never touches another action's failure", () => {
    const a = started(openGitAction(INITIAL_GIT_ACTION, "commit"), COMMIT);
    const b = started(openGitAction(a.state, "push"), PUSH);
    const firstFailed = gitActionFailed(b.state, "commit", a.requestId, "commit boom");
    const bothFailed = gitActionFailed(firstFailed, "push", b.requestId, "push boom");
    expect(gitActionView(bothFailed, "commit").failure?.message).toBe("commit boom");
    expect(gitActionView(bothFailed, "push").failure?.message).toBe("push boom");
    expect(gitActionRetryPayload(bothFailed, "commit")).toEqual(COMMIT);
    expect(gitActionRetryPayload(bothFailed, "push")).toEqual(PUSH);
  });

  it("failed after a success notice clears that notice", () => {
    const a = started(INITIAL_GIT_ACTION, MERGE);
    const done = gitActionDone(a.state, "pr-merge", a.requestId, {
      kind: "text",
      message: "Merged #4 (squash)",
    });
    const b = started(done, MERGE);
    const failed = gitActionFailed(b.state, "pr-merge", b.requestId, "boom");
    expect(gitActionView(failed, "pr-merge").notice).toBeNull();
    expect(gitActionView(failed, "pr-merge").failure?.message).toBe("boom");
  });

  it("clears only transport failures once the host answers again", () => {
    const a = started(openGitAction(INITIAL_GIT_ACTION, "commit"), COMMIT);
    const b = started(openGitAction(a.state, "push"), PUSH);
    const failedCommit = gitActionFailed(
      b.state,
      "commit",
      a.requestId,
      "Error: native host timed out (git-commit)",
    );
    const failedPush = gitActionFailed(
      failedCommit,
      "push",
      b.requestId,
      "fatal: not a git repository",
    );
    const cleared = clearGitActionTransportErrors(failedPush, (message) =>
      message.includes("native host timed out"),
    );
    expect(gitActionView(cleared, "commit").failure).toBeNull();
    expect(gitActionView(cleared, "push").failure?.message).toBe(
      "fatal: not a git repository",
    );
    expect(
      clearGitActionTransportErrors(cleared, (message) =>
        message.includes("native host timed out"),
      ),
    ).toBe(cleared);
    expect(clearGitActionTransportErrors(failedPush, () => true).failures).toEqual({});
  });

  it("reads the text of a text notice", () => {
    const a = started(INITIAL_GIT_ACTION, PUSH);
    const done = gitActionDone(a.state, "push", a.requestId, {
      kind: "text",
      message: "Pushed main to origin/main",
    });
    expect(gitActionNoticeText(gitActionView(done, "push"))).toBe(
      "Pushed main to origin/main",
    );
  });
});
