import { describe, expect, it } from "bun:test";
import {
  INITIAL_SKILL_PUBLISH,
  beginSkillPublish,
  closeSkillPublish,
  isSkillPublishCurrent,
  openSkillPublish,
  setSkillPublishReplace,
  setSkillPublishTarget,
  skillPublishDone,
  skillPublishFailed,
  skillPublishKey,
  skillPublishRow,
  type SkillPublishPayload,
} from "../src/workspace/skillPublish";

const IDLE_ROW = {
  form: null,
  busy: false,
  error: null,
  retryRequest: null,
  notice: null,
};

const A = skillPublishKey("claude", "alpha");
const B = skillPublishKey("codex", "beta");

function payload(overrides: Partial<SkillPublishPayload> = {}): SkillPublishPayload {
  return {
    skill: "alpha",
    source: "claude",
    path: "/skills/alpha/SKILL.md",
    target: "codex",
    replace: false,
    cwd: "/project",
    ...overrides,
  };
}

describe("skill publish model", () => {
  it("starts with every skill idle and no form, error, or notice", () => {
    expect(skillPublishRow(INITIAL_SKILL_PUBLISH, A)).toEqual(IDLE_ROW);
    expect(skillPublishRow(INITIAL_SKILL_PUBLISH, B)).toEqual(IDLE_ROW);
  });

  it("opens a form only for the clicked skill and keeps another open form", () => {
    const first = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    expect(skillPublishRow(first, A)).toEqual({
      ...IDLE_ROW,
      form: { target: "codex", replace: false },
    });
    expect(skillPublishRow(first, B)).toEqual(IDLE_ROW);
    const second = openSkillPublish(first, B, "claude");
    expect(skillPublishRow(second, A).form).toEqual({
      target: "codex",
      replace: false,
    });
    expect(skillPublishRow(second, B).form).toEqual({
      target: "claude",
      replace: false,
    });
  });

  it("updates target and replace only on that skill's form", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const withB = openSkillPublish(opened, B, "claude");
    const retargeted = setSkillPublishTarget(withB, A, "cursor");
    const replacing = setSkillPublishReplace(retargeted, A, true);
    expect(skillPublishRow(replacing, A).form).toEqual({
      target: "cursor",
      replace: true,
    });
    expect(skillPublishRow(replacing, B).form).toEqual({
      target: "claude",
      replace: false,
    });
  });

  it("marks only the clicked skill busy and clears only its own failure and notice", () => {
    const openedA = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const failedA = beginSkillPublish(openedA, A, payload());
    const failed = skillPublishFailed(failedA.state, A, failedA.requestId!, "boom");
    const openedB = openSkillPublish(failed, B, "claude");
    const startedB = beginSkillPublish(openedB, B, payload({ skill: "beta", source: "codex", target: "claude" }));
    expect(startedB.started).toBe(true);
    expect(skillPublishRow(startedB.state, A)).toEqual({
      form: { target: "codex", replace: false },
      busy: false,
      error: "boom",
      retryRequest: payload(),
      notice: null,
    });
    expect(skillPublishRow(startedB.state, B)).toMatchObject({
      busy: true,
      error: null,
      notice: null,
    });
  });

  it("drops a repeat publish on the same skill while another skill can still start", () => {
    const openedA = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const first = beginSkillPublish(openedA, A, payload());
    const repeat = beginSkillPublish(first.state, A, payload({ target: "cursor" }));
    expect(repeat.started).toBe(false);
    expect(repeat.requestId).toBeNull();
    expect(repeat.state).toBe(first.state);
    expect(isSkillPublishCurrent(repeat.state, A, first.requestId!)).toBe(true);
    const openedB = openSkillPublish(repeat.state, B, "claude");
    const second = beginSkillPublish(openedB, B, payload({ skill: "beta", source: "codex", target: "claude" }));
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(skillPublishRow(second.state, A).busy).toBe(true);
    expect(skillPublishRow(second.state, B).busy).toBe(true);
  });

  it("does not block another skill's form or publish while the first is in flight", () => {
    const openedA = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const first = beginSkillPublish(openedA, A, payload());
    const openedB = openSkillPublish(first.state, B, "claude");
    expect(skillPublishRow(openedB, B).form).toEqual({
      target: "claude",
      replace: false,
    });
    expect(skillPublishRow(openedB, A).busy).toBe(true);
    const disabledUpdate = setSkillPublishTarget(openedB, A, "cursor");
    expect(disabledUpdate).toBe(openedB);
  });

  it("clears only the settled skill's spinner and form and sets its notice", () => {
    const openedA = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const first = beginSkillPublish(openedA, A, payload());
    const openedB = openSkillPublish(first.state, B, "claude");
    const second = beginSkillPublish(openedB, B, payload({ skill: "beta", source: "codex", target: "claude" }));
    const settled = skillPublishDone(
      second.state,
      A,
      first.requestId!,
      "Published alpha to Codex",
    );
    expect(skillPublishRow(settled, A)).toEqual({
      form: null,
      busy: false,
      error: null,
      retryRequest: null,
      notice: "Published alpha to Codex",
    });
    expect(skillPublishRow(settled, B).busy).toBe(true);
    expect(skillPublishRow(settled, B).notice).toBeNull();
  });

  it("keeps the form, clears the spinner, and remembers the exact payload on failure", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const request = payload({ target: "cursor", replace: true });
    const started = beginSkillPublish(opened, A, request);
    const failed = skillPublishFailed(
      started.state,
      A,
      started.requestId!,
      "The host is not reachable.",
    );
    expect(skillPublishRow(failed, A)).toEqual({
      form: { target: "cursor", replace: true },
      busy: false,
      error: "The host is not reachable.",
      retryRequest: request,
      notice: null,
    });
  });

  it("keeps another skill's form, failure, and notice when one skill fails", () => {
    const openedB = openSkillPublish(INITIAL_SKILL_PUBLISH, B, "claude");
    const firstB = beginSkillPublish(openedB, B, payload({ skill: "beta", source: "codex", target: "claude" }));
    const noticeB = skillPublishDone(firstB.state, B, firstB.requestId!, "Published beta");
    const openedA = openSkillPublish(noticeB, A, "codex");
    const firstA = beginSkillPublish(openedA, A, payload());
    const failed = skillPublishFailed(firstA.state, A, firstA.requestId!, "nope");
    expect(skillPublishRow(failed, B).notice).toBe("Published beta");
    expect(skillPublishRow(failed, B).error).toBeNull();
    expect(skillPublishRow(failed, A).error).toBe("nope");
    expect(skillPublishRow(failed, A).notice).toBeNull();
  });

  it("ignores a stale success reply", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const first = beginSkillPublish(opened, A, payload());
    const failed = skillPublishFailed(first.state, A, first.requestId!, "first failed");
    const second = beginSkillPublish(failed, A, payload({ target: "cursor" }));
    const stale = skillPublishDone(second.state, A, first.requestId!, "stale");
    expect(stale).toBe(second.state);
    expect(skillPublishRow(stale, A).busy).toBe(true);
    expect(skillPublishRow(stale, A).notice).toBeNull();
  });

  it("ignores a stale failure reply", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const first = beginSkillPublish(opened, A, payload());
    const failed = skillPublishFailed(first.state, A, first.requestId!, "first failed");
    const second = beginSkillPublish(failed, A, payload({ target: "cursor" }));
    const stale = skillPublishFailed(second.state, A, first.requestId!, "stale");
    expect(stale).toBe(second.state);
    expect(skillPublishRow(stale, A).busy).toBe(true);
    expect(skillPublishRow(stale, A).error).toBeNull();
  });

  it("replays the failed payload on Try again even after the form changed", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const request = payload({ target: "cursor", replace: true });
    const started = beginSkillPublish(opened, A, request);
    const failed = skillPublishFailed(started.state, A, started.requestId!, "first failed");
    const edited = setSkillPublishTarget(failed, A, "antigravity");
    const retry = beginSkillPublish(
      edited,
      A,
      skillPublishRow(edited, A).retryRequest!,
    );
    expect(retry.started).toBe(true);
    expect(skillPublishRow(retry.state, A).error).toBeNull();
    expect(skillPublishRow(retry.state, A).form).toEqual({
      target: "cursor",
      replace: true,
    });
    expect(skillPublishRow(retry.state, A).busy).toBe(true);
  });

  it("closes one idle form and clears its failure or notice without touching another skill", () => {
    const openedA = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const openedB = openSkillPublish(openedA, B, "claude");
    const closed = closeSkillPublish(openedB, A);
    expect(skillPublishRow(closed, A)).toEqual(IDLE_ROW);
    expect(skillPublishRow(closed, B).form).toEqual({
      target: "claude",
      replace: false,
    });
  });

  it("ignores Cancel while that skill's publish is in flight", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "codex");
    const started = beginSkillPublish(opened, A, payload());
    expect(closeSkillPublish(started.state, A)).toBe(started.state);
  });

  it("refuses to begin a publish without a target", () => {
    const opened = openSkillPublish(INITIAL_SKILL_PUBLISH, A, "");
    const refused = beginSkillPublish(opened, A, payload({ target: "  " }));
    expect(refused.started).toBe(false);
    expect(refused.requestId).toBeNull();
    expect(refused.state).toBe(opened);
  });

  it("ignores replies when no request is pending", () => {
    expect(
      skillPublishDone(INITIAL_SKILL_PUBLISH, A, 1, "nothing"),
    ).toBe(INITIAL_SKILL_PUBLISH);
    expect(skillPublishFailed(INITIAL_SKILL_PUBLISH, A, 1, "nothing")).toBe(
      INITIAL_SKILL_PUBLISH,
    );
  });
});
