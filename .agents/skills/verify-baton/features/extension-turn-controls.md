# Extension turn controls

## Sub-features

- `extension/src/workspace/turnControl.ts` owns one lifecycle for the composer's turn controls: Steer and Interrupt on a running turn, Retry turn on a failed turn, and the permission mode switch. Every control is keyed by (thread, action) through `turnControlKey`, so at most one request per key is in flight.
- A repeat click on the control that is still working is dropped (`beginTurnControl` returns `started: false`); another control on the same thread, or the same control on another thread, starts independently without clearing the first key's spinner or failure.
- Only the newest request id settles a key (`isTurnControlCurrent`, `turnControlDone`, `turnControlFailed`); a stale success or stale failure for an older request id changes nothing.
- Starting a control clears only its own previous failure. A failure clears the spinner and shows its error inline above the composer, never the workspace banner: a transport failure reads `Baton Helper is not responding.` and a host error keeps its own message. The failure keeps the request's exact payload (`TurnControlFailure.payload`), not a later draft.
- `retryTurnControl` replays that exact payload with a new request id: the steer text, reply target, and idempotency key; the interrupt idempotency key; the retry turn number and idempotency key; or the permission mode (permission payloads carry no idempotency key, so Try again replays the same arguments). A replayed steer the running turn rejects queues under a derived `<key>:queue` idempotency key so a request that already landed is not sent twice.
- `useTurnControlController` in `extension/src/workspace/App.tsx` renders each busy control with its own spinner (`BusyLabel`), `aria-busy`, and disabled state: `Steering...`, `Stopping...`, `Retrying...`, and the busy permission chip. `resetTurnControl` clears every pending request and failure on a thread switch while keeping `seq` monotonic.
- `refreshQueue` paints its queue and error only while the active thread id still matches, so a steer queue refresh that lands after a thread switch cannot repaint the old queue; after Try again starts a retry, a stale failure for the earlier request id is ignored and the retry stays busy.
- The packed e2e covers held-request, timeout, retry, and thread-switch races; `BATON_E2E_TURN_CONTROL_RACE_SCREENSHOT` captures the inline failure and kept draft at 1448x1018.
- The formal gate `extension-turn-control-state-machine` models the same transitions and invariants; the statechart evidence lives under `local_docs/verification/evidence/extension-turn-control-statechart-20260101/`.

## How to get to it (user POV)

Start a turn, then click Steer or Interrupt. Or let a turn fail and click Retry turn, or change the permission mode from the chip. While a control is working it shows a spinner, is disabled, and a second click is ignored; the other controls stay usable. Hold the helper offline or time a request out and the control shows `Baton Helper is not responding.` with Try again above the composer; the draft stays in the composer and nothing appears in the workspace banner. A host error shows its own message with the same Try again. Try again sends the same request again: Steer, Interrupt, and Retry turn reuse their idempotency keys, and the permission switch replays the same mode. Switch threads while a control is in flight and the stale reply paints nothing on the new thread.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_E2E_TURN_CONTROL_RACE_SCREENSHOT=/tmp/turn-control-race.png BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e holds one request per control through a `chrome.runtime.sendMessage` gate: it asserts the spinner, `aria-busy`, disabled, dropped repeat click, timeout to the inline failure with Try again and no workspace banner, identical replayed args for all four controls (with the same idempotency key for steer, interrupt, and retry turn, and the same mode for permission), and a held permission change resolved after a thread switch painting nothing.

## Gotchas

- `turnControlKey` joins action and thread id with a colon; action names contain no colon, so keys cannot collide across actions or threads.
- `turnControlView` returns `busy`, `action`, `error`, and `retryPayload` for one key; an empty thread id is always idle.
- Unit proof: `extension/tests/turnControl.test.ts` (22 tests / 67 expects) drives `beginTurnControl`, `isTurnControlCurrent`, `turnControlDone`, `turnControlFailed`, `retryTurnControl`, `turnControlView`, and `resetTurnControl`.
