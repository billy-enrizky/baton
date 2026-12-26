# Queued follow-ups

## Sub-features
- A message sent while a turn is running is steered on a harness that supports it and queued durably otherwise.
- After a Claude steer is written, a running foreground Bash, PowerShell, Task, or Agent call is asked to move to the background so the steer is not held behind the tool. The control request retries a false or missing reply for up to 15 seconds, and one move is shared across repeated steers.
- `/queue` opens a picker over the current thread's queued messages.
- Enter sends the selected item now, `e` hands an `/queue edit <n> ` command to the composer, `d` deletes the selected item, and `c` twice clears the queue.
- Ctrl+Up and Ctrl+Down reorder the selected item and persist the new order.
- `/queue send <n>`, `/queue edit <n> <text>`, `/queue move <from> <to>`, and `/queue clear` remain for scripts and exact commands.
- A paired client with the read scope lists the same queue with `baton attach --queue`; the operate scope deletes one stable id with `--delete-queue <id>`.
- A remote queue drain carries a host-assigned drain id through `UserEcho` and `TurnRejected`, so a late echo or rejection from another submission with the same delivered text cannot clear or restore the drain, and a rejected drain restores the raw queued text once.

## How to get to it (user POV)

While a turn runs, send a second message. On Codex, Claude, and OpenCode it is steered into the live turn; elsewhere it is queued. Type `/queue` to see the queue. The picker header names the count and every key, and each row is a one-line preview.

## Approach

`TuiState.queued_messages` mirrors the durable `queued_messages` table. The picker reads that list and writes through `replace_queued_messages`, `take_queued_message`, and `clear_queued_messages`, so a delete, move, send, or clear survives a restart. Sending removes the row before dispatching, which keeps a failed dispatch from duplicating the message. The picker closes when the last item is deleted.

The picker's `e` hands `/queue edit <n> ` to the composer with the cursor at the end. While the composer holds that command, `sync_queue_edit_draft` saves the text and the stable queued row id in `queue_edit_drafts` after every terminal event that changed the composer, so keys, paste, and palette or terminal insertions all persist. The captured row id wins while the row exists, so a consumed head row cannot rebind the draft to the next item, and submit resolves the original row at its current position. A fresh process or a return to the thread restores the line only when the in-memory tab draft is empty; the restored index follows the row, and a draft whose row is gone is discarded. A queue rewrite, clear, rewind, or compact deletes the draft in the same transaction.

Remote queue drains in `src/serve.rs` record each in-flight drain under a monotonic host id and the queue row's raw text. The engine echoes that id on `UserEcho` and on `TurnRejected`; a drain is cleared only by its own echo and restored only by its own rejection on the same thread. Direct submissions, retries, and steers carry no drain id, so an earlier turn with byte-identical goal-prefixed text cannot erase a newer pending drain.

## Remote queue

`baton attach --url <url> --thread <id> --queue [--json]` lists each queued follow-up with its stable database id. `--delete-queue <queue-id>` removes exactly that row with the operate scope, writes a `queue.delete` audit row in the same transaction, and returns the stored success on an idempotency-key replay. A read grant can list but not delete. A missing id or another key after a successful delete answers `not_found`; a read-scope delete answers `not_permitted`.

## Alternatives considered

A second action picker per item would add a level for four actions that fit in the footer. A free-form editor inside the overlay would duplicate the composer. The picker hands edit back to the composer instead.

## Gotchas
- `c` clears only after a second press. The first press turns the header into a warning that names the count.
- The overlay shows at most eight rows. Use the exact `/queue move` command for a queue longer than eight when the target is off screen.
- A queued item is per thread. Switching threads shows that thread's queue.
- Sending a queued item is not undoable from the TUI; the transcript records the sent text.
- One queued-edit draft exists per thread. Opening another edit replaces it; a draft whose target row was consumed or rewritten is discarded instead of editing a different item.

## Proof

- `queue_command_opens_a_picker_and_sends_the_selected_item`
- `queue_picker_deletes_and_clears_with_a_second_press`
- `queue_picker_moves_the_selected_item_and_hands_edit_to_the_composer`
- `queue_edit_draft_survives_a_restart_and_follows_the_queued_row`
- `store::tests::queue_edit_drafts_round_trip_and_replace`
- `store::tests::a_queue_rewrite_or_clear_discards_the_edit_draft`
- `store::tests::a_schema_27_store_gains_the_queue_edit_draft_table`
- `queue_edit_draft_probe.py` against the real TUI: a consumed head row keeps the draft on its original row, the restored line submits to that row, and a stale target is discarded
- `queue_command_lists_and_clears_persisted_messages`
- `queue_send_edit_and_move_control_the_durable_queue`
- `queue_rejects_out_of_range_positions_and_keeps_the_queue`
- `a_successful_turn_pops_the_persisted_queue`
- `serve::tests::queue_list_and_delete_require_scope_and_audit_once`
- `store::tests::queue_entries_keep_stable_ids_and_delete_by_id`
- `attach::tests::queue_response_is_typed_and_text_is_sanitized`
- `attach::tests::queue_delete_response_is_typed_and_requires_deleted`
- `tests/serve.rs::attach_lists_a_queue_over_the_socket`
- `tests/serve.rs::attach_deletes_a_queued_follow_up_over_the_socket`
- `tests/serve.rs::serve_stdin_pair_and_attach_use_the_socket`
- `remote-queue-delete-state-machine` with five mutants
- `serve::tests::a_stale_echo_for_an_earlier_submit_keeps_a_pending_drain`
- `serve::tests::a_refused_goal_prefixed_drain_restores_the_queued_text_and_prefixes_once`
- `drain_identity_probe.py` against the real host socket: the probe records that no direct turn row existed when the drain returned and that the direct turn started within 350 ms of the third retry return, so the stale echo is ordered before the drain rejection while the pending drain exists; the rejection then restores raw `continue` exactly once with a restore audit row
- `goal-queue-drain-state-machine`: host drain identity, stale echo, mismatched rejection id, cross-thread rejection, wrong-text restore, and double restore mutants
- `remote_queue_delete_probe.py` against the installed binary
- `claude_adapter::tests::claude_steer_backgrounds_a_foreground_tool_after_delivery`
- `claude_steer_background_probe.py` against the installed binary
- `steering-state-machine` before and after the change
- `steer-batch-state-machine`: registering batch, steer snapshot, retry recheck, and the result that clears an entry; five mutants fail for the named reason
- On Claude, a steer asks a foreground Bash, PowerShell, or Task call to move to the background. A call that a later call in the same assistant batch waits on stays in the foreground, because Claude starts the later call as soon as the first one moves.
