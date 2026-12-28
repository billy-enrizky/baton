/// Transcript follow: whether new output should keep the view pinned to the
/// end of the transcript, and when to offer a Scroll to end action. The
/// extension transcript scrolls the page, so the metrics are window metrics.

export const FOLLOW_THRESHOLD_PX = 96;

export type ScrollMetrics = {
  scrollTop: number;
  viewportHeight: number;
  scrollHeight: number;
};

export type FollowState = {
  following: boolean;
  threadId: string | null;
  /// New output arrived while the user was scrolled away from the end.
  activity: boolean;
};

export const INITIAL_FOLLOW: FollowState = {
  following: true,
  threadId: null,
  activity: false,
};

export type FollowEvent =
  | { type: "thread"; threadId: string | null }
  | { type: "send" }
  | { type: "content" }
  | { type: "user-scroll"; metrics: ScrollMetrics }
  | { type: "jump-to-latest" };

export function distanceFromBottom(metrics: ScrollMetrics): number {
  const max = Math.max(0, metrics.scrollHeight - metrics.viewportHeight);
  return Math.max(0, max - metrics.scrollTop);
}

export function isAtBottom(
  metrics: ScrollMetrics,
  threshold = FOLLOW_THRESHOLD_PX,
): boolean {
  return distanceFromBottom(metrics) <= threshold;
}

/// The scrollTop that puts the end of the document at the bottom edge.
export function scrollEndTop(metrics: ScrollMetrics): number {
  return Math.max(0, metrics.scrollHeight - metrics.viewportHeight);
}

/// Sending, jumping to the end, and switching threads always follow again;
/// only the user scrolling away pauses follow, and scrolling back to the end
/// resumes it. New output while paused raises the Scroll to end pill.
export function reduceFollow(state: FollowState, event: FollowEvent): FollowState {
  switch (event.type) {
    case "thread":
      return event.threadId === state.threadId
        ? state
        : { following: true, threadId: event.threadId, activity: false };
    case "send":
    case "jump-to-latest":
      return state.following && !state.activity
        ? state
        : { ...state, following: true, activity: false };
    case "content":
      if (state.following || state.activity) return state;
      return { ...state, activity: true };
    case "user-scroll": {
      const following = isAtBottom(event.metrics);
      if (following === state.following && (!following || !state.activity)) return state;
      return { ...state, following, activity: following ? false : state.activity };
    }
  }
}

/// The pill is shown only when new output is waiting off screen, so reading a
/// finished transcript never covers it.
export function showScrollToEnd(state: FollowState): boolean {
  return !state.following && state.activity;
}

/// What waits at the end of the transcript while the Scroll to end pill shows.
export function followSummary(running: boolean, queued: number): string | null {
  if (queued > 0) return queued === 1 ? "1 queued" : `${queued} queued`;
  return running ? "Working" : null;
}

export function followScrollBehavior(reducedMotion: boolean): ScrollBehavior {
  return reducedMotion ? "auto" : "smooth";
}
