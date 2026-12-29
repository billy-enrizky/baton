# Extension thread delete

## Sub-features

- `extension/src/workspace/threadDeleteModel.ts` holds the pure delete model: `THREAD_DELETE_BODY`, `THREAD_DELETE_RUNNING_WARNING`, `threadDeleteTitle`, `shortThreadId`, `deleteButtonLabel` (`Delete thread`, `Stopping turn...`, `Deleting...`), `isThreadGoneError` (`no thread matches`), `neighborThreadAfterDelete` (next live thread, then previous, then none), and `awaitThreadIdle` (15 s default timeout, 250 ms interval).
- `extension/src/workspace/ThreadDeleteDialog.tsx` renders a portal dialog (`data-thread-delete-dialog`) with the title, project and short id, body copy, running-turn warning, Cancel focused, and busy states that disable both actions and ignore Escape and backdrop.
- `extension/src/workspace/ThreadRowMenu.tsx` opens the thread row overflow menu (`data-thread-menu`) from `data-action="thread-actions"` and holds one `Delete thread` item (`data-action="delete-thread"`). Escape, outside pointerdown, and a second trigger click close the menu.
- Three entry points open the same dialog: the row overflow menu, `/delete` in the composer (with the `delete` slash suggestion row), and the command palette command `Delete active thread` (`data-palette-command="delete-thread"`).
- Confirming interrupts a running turn, waits for it to settle, deletes the thread and its transcript, checkpoints, queue, and saved side chats, writes one `thread.delete` audit row with `operate` scope, writes a `turn.interrupt` row for a running turn, removes the row from the sidebar, and selects the next live neighbor or opens a fresh draft. Cancelling writes no audit row.

## How to get to it (user POV)

Open the overflow menu on any thread row and choose Delete thread, or type `/delete` in the composer, or open the command palette and run Delete active thread. Read the confirmation, press Cancel to keep the thread, or confirm to delete it.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e thread delete block opens the row menu on a running thread, asserts one Delete thread item, reads the dialog copy and checks for no separator characters, asserts Cancel is focused, cancels and proves no `thread.delete` audit row, opens the same dialog from `/delete` and from the command palette and cancels both, then confirms on a running thread and asserts the dialog and row detach, the DB row is gone, exactly one `thread.delete` audit row has `operate` scope and the right thread id, and a `turn.interrupt` row exists. `BATON_E2E_THREAD_DELETE_SCREENSHOT` captures the dialog at 1448x1018.

## Gotchas

- The dialog copy must not contain a middle dot or `|`; the e2e fails if a separator appears.
- Busy states disable Escape and backdrop until the operation finishes.
- `isThreadGoneError` matches `no thread matches` so a retry of an already-completed delete resolves as success.
- Confirming while a turn runs must interrupt and wait for settle before deleting; deleting a running thread directly is a bug.
- The row menu closes on Escape, outside pointerdown, and a second trigger click, and returns focus to the opener.

## Proof

- `extension/tests/threadDeleteModel.test.ts` (6 tests): copy, busy labels, neighbor choice, bounded idle wait, gone and timeout results, not-found error matching.
- `extension/tests/thread-delete-dom.test.tsx` (5 tests): menu focus and return, Escape/outside/second-click close, dialog content and Cancel focus, busy-state locking, idle dismissal.
- Packed Chrome e2e thread delete block.
