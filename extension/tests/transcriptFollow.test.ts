import { describe, expect, test } from "bun:test";
import {
  FOLLOW_THRESHOLD_PX,
  INITIAL_FOLLOW,
  distanceFromBottom,
  followScrollBehavior,
  followSummary,
  isAtBottom,
  reduceFollow,
  scrollEndTop,
  showScrollToEnd,
  type FollowState,
  type ScrollMetrics,
} from "../src/workspace/transcriptFollow";

function metrics(overrides: Partial<ScrollMetrics> = {}): ScrollMetrics {
  return { scrollTop: 0, viewportHeight: 800, scrollHeight: 2000, ...overrides };
}

const following: FollowState = { following: true, threadId: "thread-a", activity: false };
const paused: FollowState = { following: false, threadId: "thread-a", activity: false };

describe("transcript follow model", () => {
  test("measures the distance from the end and clamps short documents", () => {
    expect(distanceFromBottom(metrics({ scrollTop: 1200 }))).toBe(0);
    expect(distanceFromBottom(metrics({ scrollTop: 1100 }))).toBe(100);
    expect(distanceFromBottom(metrics({ scrollTop: 5000 }))).toBe(0);
    expect(
      distanceFromBottom({ scrollTop: 0, viewportHeight: 800, scrollHeight: 300 }),
    ).toBe(0);
    expect(scrollEndTop(metrics())).toBe(1200);
    expect(
      scrollEndTop({ scrollTop: 0, viewportHeight: 800, scrollHeight: 300 }),
    ).toBe(0);
  });

  test("treats the last threshold band as the bottom", () => {
    expect(isAtBottom(metrics({ scrollTop: 1200 - FOLLOW_THRESHOLD_PX }))).toBe(true);
    expect(isAtBottom(metrics({ scrollTop: 1200 - FOLLOW_THRESHOLD_PX - 1 }))).toBe(false);
    expect(isAtBottom(metrics({ scrollTop: 1200 - 20 }), 10)).toBe(false);
    expect(isAtBottom(metrics({ scrollTop: 1200 - 10 }), 10)).toBe(true);
  });

  test("thread switches, sends, and jump-to-latest follow again and clear activity", () => {
    const waiting: FollowState = { following: false, threadId: "thread-a", activity: true };
    expect(reduceFollow(INITIAL_FOLLOW, { type: "thread", threadId: "thread-a" })).toEqual({
      following: true,
      threadId: "thread-a",
      activity: false,
    });
    const same = reduceFollow(paused, { type: "thread", threadId: "thread-a" });
    expect(same).toBe(paused);
    expect(reduceFollow(paused, { type: "thread", threadId: "thread-b" })).toEqual({
      following: true,
      threadId: "thread-b",
      activity: false,
    });
    expect(reduceFollow(waiting, { type: "send" })).toEqual({
      following: true,
      threadId: "thread-a",
      activity: false,
    });
    expect(reduceFollow(waiting, { type: "jump-to-latest" })).toEqual({
      following: true,
      threadId: "thread-a",
      activity: false,
    });
    expect(reduceFollow(following, { type: "send" })).toBe(following);
    expect(reduceFollow(following, { type: "jump-to-latest" })).toBe(following);
  });

  test("new content while paused raises the pill once, and following ignores it", () => {
    expect(reduceFollow(following, { type: "content" })).toBe(following);
    const raised = reduceFollow(paused, { type: "content" });
    expect(raised).toEqual({ following: false, threadId: "thread-a", activity: true });
    expect(showScrollToEnd(raised)).toBe(true);
    expect(showScrollToEnd(paused)).toBe(false);
    expect(reduceFollow(raised, { type: "content" })).toBe(raised);
  });

  test("only a user scroll away pauses follow and scrolling back resumes it", () => {
    const away = reduceFollow(following, {
      type: "user-scroll",
      metrics: metrics({ scrollTop: 300 }),
    });
    expect(away).toEqual({ following: false, threadId: "thread-a", activity: false });
    const stillAway = reduceFollow(away, {
      type: "user-scroll",
      metrics: metrics({ scrollTop: 500 }),
    });
    expect(stillAway).toBe(away);
    const waiting = reduceFollow(away, { type: "content" });
    const stillWaiting = reduceFollow(waiting, {
      type: "user-scroll",
      metrics: metrics({ scrollTop: 400 }),
    });
    expect(stillWaiting).toBe(waiting);
    const back = reduceFollow(waiting, {
      type: "user-scroll",
      metrics: metrics({ scrollTop: 1200 - 40 }),
    });
    expect(back).toEqual({ following: true, threadId: "thread-a", activity: false });
    expect(
      reduceFollow(back, { type: "user-scroll", metrics: metrics({ scrollTop: 1200 }) }),
    ).toBe(back);
  });

  test("names what waits at the end without separator characters", () => {
    expect(followSummary(false, 0)).toBeNull();
    expect(followSummary(true, 0)).toBe("Working");
    expect(followSummary(true, 1)).toBe("1 queued");
    expect(followSummary(false, 3)).toBe("3 queued");
    expect(followSummary(true, 3)).not.toContain("·");
  });

  test("scrolls smoothly unless reduced motion is requested", () => {
    expect(followScrollBehavior(false)).toBe("smooth");
    expect(followScrollBehavior(true)).toBe("auto");
  });
});
