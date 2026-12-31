# ACP compaction reports

## Sub-features
- A standard `compaction_update` notification maps to a `compact` tool row: `in_progress` starts with `compacting context`, `completed` finishes with `context compacted`, `failed` finishes as a failed row with `failed` or `failed: <reason>`, and `cancelled` finishes as a failed row with `cancelled`.
- OpenCode reports compaction through `session_info_update._meta["opencode/compaction"]` when the client does not advertise `session.compaction` (Baton keeps the strict built-in capability shape). `started` and `completed` map like the standard statuses; a `failed` marker with `aborted` or `compaction.interrupted` maps to `cancelled`, a `compaction.failed` defect with a multi-line cause shows `failed` without the cause, and any other error message becomes `failed: <reason>`.
- `compaction_summary_chunk` counts as turn activity so the turn does not settle early, but never joins the assistant reply or a tool row.
- A compaction start closes every assistant message streamed before it: the runtime stores each message id's text before the compact row and the TUI shows each one once, a turn that ends right after the boundary still reports that reply as its final answer, text streamed afterward is a separate message, and a completion that repeats the closed reply does not store or render it twice.
- A tool boundary opens only for a new running tool: a progress update for the tool already running (`in_progress` on the same id) updates its row without closing the reply, a completed id is no longer running so a reused id opens a new boundary, and a tool call with an empty id is always new.
- An ordinary tool start closes the pending message too: a compaction after an ordinary tool closes only the text streamed since that tool, and a snapshot `agent_message` arriving after a tool boundary is stored and rendered as its own reply even when its text matches the last flushed reply.
- A complete snapshot `agent_message` buffered before a new tool boundary is stored and shown once: the snapshot replaces the streamed prefix in the pre-tool buffer instead of appending to it, text streamed after the boundary is its own reply, a second snapshot message replaces only its own streamed prefix so the earlier message stays buffered and the boundary stores both in order, and a tool start after that snapshot that flushes no text keeps the snapshot's shown-reply tracking so its completion is not suppressed.
- The secondary pane does not repeat a pre-tool block it already loaded from stored history: while the thread's live turn is known, the leading live blocks whose count matches the stored assistant rows for that turn are skipped, so a row the runtime stored redacted still matches its live block, and the next reply after a tool boundary still renders once.
- Text assembled across streamed deltas is redacted before the pre-tool store, so a secret split across deltas never reaches the transcript and its redacted completion is not stored twice.
- Updates queued behind a prompt reply are drained before the turn ends, including when the prompt fails, so a failed compaction report sent just before a JSON-RPC error still shows its compact row. The reader enqueues a prompt-reply marker before it signals the prompt result, so turn content and compaction reports the agent sends after its reply are kept out of the finished turn, while session-scoped `session_info_update`, `usage_update`, and `goal_updated` still apply while a held turn waits for its background tasks.
- Compaction reports queued before the next prompt are stale turn content and are dropped by the pre-prompt drain, like a trailing message chunk or idle `state_update`.

## How to get to it (user POV)
Run an ACP harness that compacts its own context during a turn (or configure a fake agent that reports compaction). The transcript shows a `compact` row while the compaction runs and its final state when it ends, with the provider's short error for a failure and no internal defect trace or summary text.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --lib adapters::acp::tests::acp_compaction
cargo test --locked --lib adapters::acp::tests::opencode_compaction
cargo test --locked --lib adapters::acp::tests::a_compaction
cargo test --locked --lib adapters::acp::tests::a_snapshot_message_survives_a_tool_boundary
cargo test --locked --lib runtime::tests::a_reply_flushed_at_a_tool_boundary_is_not_stored_twice
cargo test --locked --lib runtime::tests::a_new_reply_after_a_tool_boundary_is_stored_even_when_its_text_matches
cargo test --locked --lib runtime::tests::a_snapshot_message_after_a_tool_boundary_is_stored_even_when_its_text_matches
cargo test --locked --lib runtime::tests::a_secret_split_across_deltas_is_redacted_before_a_tool_boundary
cargo test --locked --lib tui::tests::a_completion_closed_by_a_compaction_row_renders_once
cargo test --locked --lib tui::tests::a_snapshot_message_after_a_compaction_boundary_renders_its_own_reply
cargo test --locked --lib tui::tests::the_secondary_pane_renders_a_compaction_closed_reply_above_its_tool
cargo test --locked --lib adapters::acp::tests::a_repeated_compaction_progress_update_does_not_close_the_reply
cargo test --locked --lib adapters::acp::tests::a_repeated_tool_progress_update_does_not_close_the_reply
cargo test --locked --lib adapters::acp::tests::a_reused_tool_id_after_completion_opens_a_new_boundary
cargo test --locked --lib adapters::acp::tests::a_snapshot_replaces_the_pre_tool_buffer_at_a_compaction_boundary
cargo test --locked --lib adapters::acp::tests::two_snapshot_messages_keep_both_in_the_pre_tool_buffer
cargo test --locked --lib runtime::tests::a_tool_progress_update_does_not_split_the_reply
cargo test --locked --lib runtime::tests::a_snapshot_before_a_tool_boundary_is_stored_once
cargo test --locked --lib runtime::tests::text_after_a_snapshot_boundary_is_a_separate_reply
cargo test --locked --lib runtime::tests::two_snapshot_messages_before_a_tool_are_stored_together
cargo test --locked --lib tui::tests::a_tool_progress_update_does_not_split_the_reply
cargo test --locked --lib tui::tests::a_snapshot_after_a_tool_boundary_is_flushed_at_the_next_tool_start
cargo test --locked --lib tui::tests::a_snapshot_before_a_tool_boundary_closes_the_snapshot_text
cargo test --locked --lib tui::tests::the_background_pane_flushes_a_snapshot_at_the_next_tool_start
cargo test --locked --lib tui::tests::the_secondary_pane_does_not_repeat_a_pre_tool_block_loaded_from_history
cargo test --locked --lib tui::tests::a_snapshot_replaces_only_its_own_message_before_a_tool
cargo test --locked --lib tui::tests::the_secondary_pane_skips_a_loaded_block_whose_live_text_was_redacted
cargo test --locked --test acp_adapter acp_compaction
cargo test --locked --test acp_adapter acp_compaction_report_sent_after_the_prompt_reply_does_not_reach_the_turn
cargo test --locked --test acp_adapter acp_session_metadata_after_the_prompt_reply_still_reaches_a_held_turn
uv run --no-project python .agents/skills/verify-baton/scripts/acp_compaction_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
JAVA_HOME=/opt/homebrew/opt/openjdk bash local_docs/verification/acp-compaction-state-machine/run.sh
```

The probe registers a fake configured ACP agent, sends a prompt, holds the first in-progress compaction until the running row is visible, then completes it, sends a summary chunk, an OpenCode hidden-defect marker, an aborted marker, and a standard failure with a reason. Its second turn streams `early reply`, starts and completes a compaction row, and ends the turn. Its third turn sends a failed compaction report (`compaction turn failed`) and then a JSON-RPC error reply, so the failed row must be stored and rendered before the turn fails. The probe checks the live running row, the exact persisted `✓ compact context compacted`, `✗ compact failed`, `✗ compact cancelled`, `✗ compact failed: quota exceeded`, and `✗ compact failed: compaction turn failed` rows, the exact stored assistant rows (`final reply` for the first turn, one `early reply` for the second, none for the failed third), the failed third turn phase, that `early reply` never appears twice on any redraw frame (the `frame_peak` helper replays every completed frame from the raw transcript and a 1 -> 2 -> 1 self-test runs before spawning; `boundary_frame_peak == 1`), and that no summary or defect trace reaches the transcript or store. The run works in 18 checks at `acp-compaction-1798694986-32886` (provenance true, binary sha256 `f94a76d80a2b305d6ce30184ab52726b9188c31787c63d3c7a1b46dc288f939b`) and leaves `screen.txt`, `boundary-screen.txt`, `error-screen.txt`, `mid-screen.txt`, `transcript.raw`, and `summary.json` in the evidence directory; the old `~/.local/bin/baton` control fails 14/18 at `acp-compaction-1798658419-30044`.

## Gotchas
- The fake agent must hold after `in_progress` until the probe writes the release file; otherwise the running row may be replaced before the screen snapshot.
- The probe isolates `HOME`, `BATON_HOME`, and every harness home, disables auto-import, and filters message rows by the one isolated thread, so a real local Codex or Claude store never leaks into the assertions.
- The OpenCode marker requires `messageId`; a marker without one is ignored, as is a `compaction_update` without `compactionId` or a known status.
- A completion that repeats text already flushed at a tool boundary is suppressed only when no new text streamed after that boundary, so a later distinct message with the same words is still stored and shown; a snapshot `agent_message` after the boundary invalidates that tracking and is stored even when its text matches.
- `frame_peak` needs completed frames: a redraw starts with the hide-cursor sequence and ends with the SGR reset, and an unfinished trailing frame is skipped rather than sampled mid-paint.
- The formal contract lives in the local `acp-compaction-state-machine` gate: every report leaves a row, start and completion details match, failures and cancellations stay failed rows, a multi-line defect cause stays hidden, summary chunks never join reply text, a compaction start closes every message streamed before it so each closed reply is stored and shown once, an ordinary tool start flushes and clears the pre-tool buffer, text after a boundary is a separate message, a snapshot reply after a tool boundary is never suppressed, a split secret is redacted before the flush, a progress update for a running tool never splits the reply, a snapshot buffered before a tool boundary is stored once, and a tool start after a snapshot that flushes no text keeps the snapshot's shown-reply tracking. The model has 21 invariants (including `TypeOK`) and 15 mutants; the mutants catch ignoring a report, treating a summary as text, completing a failure, leaking a defect cause, dropping a cancellation, leaving the earlier message streaming, replaying the closed reply at turn end, flushing only the newest message, keeping the pre-tool buffer across an ordinary tool, suppressing a snapshot reply, flushing an unredacted split secret, splitting the reply on a progress update, storing the snapshot twice, clearing the snapshot tracking on an empty tool start, and overwriting the first message with a second snapshot. The current statechart is `local_docs/verification/evidence/acp-compaction-statechart-20261231-r5/` (422 states, 1198 steps, 10 chart states, 20 arrows, 456 hidden steps, 21 rules including NoDeadlock).
