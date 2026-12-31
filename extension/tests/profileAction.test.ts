import { describe, expect, it } from "bun:test";
import {
  INITIAL_PROFILE_ACTION,
  beginProfileAction,
  isProfileActionCurrent,
  profileActionDone,
  profileActionFailed,
  profileActionRow,
} from "../src/workspace/profileAction";

const IDLE_ROW = {
  busy: false,
  error: null,
  retryProfile: null,
};

describe("profile action model", () => {
  it("starts with every provider idle and no error", () => {
    expect(profileActionRow(INITIAL_PROFILE_ACTION, "codex")).toEqual(IDLE_ROW);
  });

  it("marks only the clicked provider busy", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(profileActionRow(first.state, "codex")).toEqual({
      busy: true,
      error: null,
      retryProfile: null,
    });
    expect(profileActionRow(first.state, "claude")).toEqual(IDLE_ROW);
  });

  it("drops a repeat click on the provider that is still switching", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const again = beginProfileAction(first.state, "codex", "default");
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isProfileActionCurrent(again.state, "codex", first.requestId!)).toBe(true);
  });

  it("starts another provider while the first provider is still switching", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const second = beginProfileAction(first.state, "claude", "work");
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(profileActionRow(second.state, "codex").busy).toBe(true);
    expect(profileActionRow(second.state, "claude")).toMatchObject({ busy: true });
  });

  it("clears only the settled provider's spinner", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const second = beginProfileAction(first.state, "claude", "work");
    const settled = profileActionDone(second.state, "codex", first.requestId!);
    expect(profileActionRow(settled, "codex").busy).toBe(false);
    expect(profileActionRow(settled, "claude").busy).toBe(true);
  });

  it("shows a failure on the failed provider only and remembers Try again", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const second = beginProfileAction(first.state, "claude", "work");
    const failed = profileActionFailed(
      second.state,
      "codex",
      first.requestId!,
      "The host is not reachable.",
    );
    expect(profileActionRow(failed, "codex")).toEqual({
      busy: false,
      error: "The host is not reachable.",
      retryProfile: "work",
    });
    expect(profileActionRow(failed, "claude")).toEqual({
      busy: true,
      error: null,
      retryProfile: null,
    });
  });

  it("keeps another provider's failure when a provider starts its own switch", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const failed = profileActionFailed(
      first.state,
      "codex",
      first.requestId!,
      "The host is not reachable.",
    );
    const other = beginProfileAction(failed, "claude", "work");
    expect(other.started).toBe(true);
    expect(profileActionRow(other.state, "codex")).toEqual({
      busy: false,
      error: "The host is not reachable.",
      retryProfile: "work",
    });
    expect(profileActionRow(other.state, "claude")).toMatchObject({
      busy: true,
      error: null,
    });
  });

  it("keeps a failure on each provider when both fail", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const second = beginProfileAction(first.state, "claude", "work");
    const firstFailed = profileActionFailed(
      second.state,
      "codex",
      first.requestId!,
      "first failed",
    );
    const bothFailed = profileActionFailed(
      firstFailed,
      "claude",
      second.requestId!,
      "second failed",
    );
    expect(profileActionRow(bothFailed, "codex").error).toBe("first failed");
    expect(profileActionRow(bothFailed, "codex").retryProfile).toBe("work");
    expect(profileActionRow(bothFailed, "claude").error).toBe("second failed");
    const retried = beginProfileAction(bothFailed, "codex", "work");
    expect(profileActionRow(retried.state, "codex").error).toBeNull();
    expect(profileActionRow(retried.state, "claude").error).toBe("second failed");
  });

  it("drops a stale reply before it clears the newer spinner or sets an error", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const failed = profileActionFailed(
      first.state,
      "codex",
      first.requestId!,
      "old failure",
    );
    const retry = beginProfileAction(failed, "codex", "work");
    expect(retry.requestId).toBe(2);
    expect(profileActionDone(retry.state, "codex", 1)).toBe(retry.state);
    expect(profileActionFailed(retry.state, "codex", 1, "old failure")).toBe(
      retry.state,
    );
    expect(profileActionRow(retry.state, "codex")).toEqual({
      busy: true,
      error: null,
      retryProfile: null,
    });
  });

  it("keeps the failed profile for Try again even after another profile starts", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "codex", "work");
    const failed = profileActionFailed(
      first.state,
      "codex",
      first.requestId!,
      "host failure",
    );
    const retry = beginProfileAction(failed, "codex", "work");
    expect(profileActionRow(retry.state, "codex")).toEqual({
      busy: true,
      error: null,
      retryProfile: null,
    });
    const settled = profileActionDone(retry.state, "codex", retry.requestId!);
    expect(profileActionRow(settled, "codex")).toEqual(IDLE_ROW);
  });

  it("clears the old failure when the provider is retried", () => {
    const first = beginProfileAction(INITIAL_PROFILE_ACTION, "claude", "work");
    const failed = profileActionFailed(
      first.state,
      "claude",
      first.requestId!,
      "host failure",
    );
    const retry = beginProfileAction(failed, "claude", "work");
    expect(retry.requestId).toBe(2);
    expect(profileActionRow(retry.state, "claude")).toEqual({
      busy: true,
      error: null,
      retryProfile: null,
    });
  });

  it("ignores replies for a provider that has no request in flight", () => {
    const done = profileActionDone(INITIAL_PROFILE_ACTION, "codex", 1);
    expect(done).toBe(INITIAL_PROFILE_ACTION);
    const failed = profileActionFailed(INITIAL_PROFILE_ACTION, "codex", 1, "late failure");
    expect(failed).toBe(INITIAL_PROFILE_ACTION);
    expect(isProfileActionCurrent(INITIAL_PROFILE_ACTION, "codex", 1)).toBe(false);
  });
});
