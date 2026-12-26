# Fork

## Sub-features
- Branch a conversation without changing the source
- Default cutoff at the latest terminal turn with an assistant reply
- Optional explicit cutoff at a terminal turn
- JSON identity for the source and fork
- New thread opens with a transcript handoff, not a shared native session

## How to get to it (user POV)
Run `baton fork [-t source] [--turn N] [--json] [title]`, or use `/fork` in the TUI.

`/btw` and `/worktree` are separate whole-thread copy paths. A side chat starts from
the entire current transcript, and a worktree can start from a draft thread with
no turns, so neither applies the reply cutoff described here.

## Driving it with the PTY/CLI harness
```sh
uv run python .agents/skills/verify-baton/scripts/fork_cutoff_probe.py --binary target/debug/baton
```

The probe seeds a completed turn, failed and interrupted tails, an imported
thread with messages and no turn rows, and an OpenCode source with a tail. It
checks the TUI, the CLI, the imported-thread path, and the refusal of a native
fork that cannot carry the cutoff.

## Gotchas
- A fork without `--turn` is refused while a source turn is open.
- A fork without `--turn` walks back over entire failed and interrupted turns that have no assistant reply. A steer stays inside the turn it joined, so the cutoff is turn-level.
- A `--turn` fork may branch through any terminal cutoff, including failed or interrupted work, while a later source turn is still running.
- Imported threads carry messages without turn rows; a fork still uses the latest assistant message and copies no turn row that does not exist.
- Terminal output and orchestration notes carry turn 0. A cutoff copy keeps only the rows recorded at or before the cutoff message, so output that ran after the reported endpoint stays out. Whole-thread paths such as `/btw` keep every row.
- An OpenCode native fork keeps the whole session, so a source with messages after the cutoff is refused with guidance instead of attaching a native session that still holds the tail.
- Native sessions, usage, queues, checkpoints, and review notes are intentionally not copied.
- `/fork` typed while a submit is pending stays in the composer with the hold notice until `TurnStarted` clears `submit_pending`; the next Enter dispatches it, and because the turn is then open `/fork` reports its open-turn refusal instead of forking. The palette and Ctrl+N paths refuse `/fork` and the other session commands with the same wait notice while the composer text stays untouched, proven by `fork_pending_input_probe.py` and the `pending-submit-hold-state-machine` gate.
- Proven by `store_fork_from_last_reply_skips_unanswered_tails`, `store_fork_from_last_reply_keeps_an_answered_failed_turn_and_refuses_an_empty_thread`, `mcp::tests::fork_without_a_turn_skips_an_unanswered_tail`, `mcp::tests::native_fork_refuses_an_opencode_tail_it_cannot_cut`, `tui::tests::fork_command_skips_an_unanswered_failed_tail`, and `fork_cutoff_probe.py`.
