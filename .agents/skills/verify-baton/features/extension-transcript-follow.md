# Extension transcript follow, scroll anchor, and offscreen asks

## Sub-features

- `extension/src/workspace/transcriptFollow.ts` holds the pure follow reducer. `FOLLOW_THRESHOLD_PX` is 96. `distanceFromBottom`, `isAtBottom`, and `scrollEndTop` use window metrics because the transcript scrolls the page. `reduceFollow` handles `thread`, `send`, `content`, `user-scroll`, and `jump-to-latest`. Only a user scroll pauses follow; a thread switch, send, or jump-to-latest resumes it and clears activity. New content while paused raises the pill once. `showScrollToEnd` is true only when follow is paused and activity is pending. `followSummary` names `N queued` or `Working`. `followScrollBehavior` returns `smooth` unless reduced motion is requested.
- `extension/src/workspace/scrollAnchor.ts` records the first visible transcript row (`firstVisibleAnchor`), computes the restore delta (`anchorDelta`), and marks an anchor stale while the window has moved more than 0.5 px (`anchorStaleForScroll`) so restoring a stale anchor cannot cancel a scroll in flight.
- `extension/src/workspace/needsYou.ts` picks the first pending ask (`firstNeedsYou`, approvals before questions, whitespace collapsed, with `Approval needed` and `Question` fallbacks) and checks whether any inline interaction card intersects the viewport (`anyInteractionVisible`).
- `extension/src/workspace/App.tsx` exposes `data-transcript-follow` with `data-following`, keys transcript rows with `data-anchor-key`, disables native anchoring with `overflow-anchor: none`, renders the `Scroll to end` pill (`data-action="scroll-to-end"`), and renders the offscreen `Needs you` pill (`data-action="needs-you"`). Choosing the Needs you pill scrolls the card into view and focuses its first choice.
- The transcript never raises the Scroll to end pill on a finished transcript or on a layout-only resize.

## How to get to it (user POV)

Send a streaming prompt (`follow sample` in the fake harness), then scroll away from the end. Remaining output raises the `Scroll to end` pill beside the composer; click it to return to the end and hide the pill. Scroll away while an approval or question card is off screen and the `Needs you` pill names the first pending ask; click it to jump to the card and focus its first choice.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e follow block sends `follow sample`, waits for the first delta, scrolls to the top, waits for `data-following="false"`, releases the rest of the stream, waits for `[data-action="scroll-to-end"]`, clicks it, asserts the transcript is within 96 px of the end and the pill is gone, then proves a finished transcript and a layout-only resize do not raise the pill. The tool-group anchor block verifies the first visible row keeps its offset while a group collapses. The approval and question blocks scroll the inline card off screen, assert the `Needs you` pill text and that it does not overlap `Scroll to end`, click it, and verify the card is in view and its first control is focused. `BATON_E2E_FOLLOW_SCREENSHOT` and `BATON_E2E_NEEDS_YOU_SCREENSHOT` capture both states at 1448x1018.

## Gotchas

- Metrics are window metrics (`scrollHeight`, `innerHeight`, `scrollY`), not a scroll container's.
- A wheel gesture clears the smooth-scroll guard; the e2e dispatches `wheel` before jumping to the top so the scroll is treated as a user scroll.
- The floating wide-screen inspector is always visible, so only inline cards raise the offscreen pill.
- Scroll anchoring skips a stale anchor while the window has moved, and records the new scroll position right after its own `scrollBy` so the next reflow still restores.
- `data-following` is the source of truth for tests; do not infer follow state from a single pixel value.

## Proof

- `extension/tests/transcriptFollow.test.ts` (7 tests): distance, threshold band, send/thread/jump resume, content while paused, user scroll pause and resume, follow summary, reduced-motion scroll behavior.
- `extension/tests/scrollAnchor.test.ts` (3 tests): first visible anchor, restore delta, stale anchor after a scroll.
- `extension/tests/needsYou.test.ts` (3 tests): approvals before questions, whitespace and fallback, viewport visibility.
- Packed Chrome e2e follow, tool-group anchor, approval, and question blocks.
