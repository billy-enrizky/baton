# Goal checks and last check

## Sub-features

- Claude injects two goal-check frames into the stream-json transcript: a synthetic user turn `Goal check-in: «objective» is still active, and <reason>` (or `. <reason>`) and a meta user turn `Stop hook feedback:\n[objective]: <reason>`. The adapter reads only root, injected (`isMeta`, `isSynthetic`, `isCompactSummary`, or a `task-notification` origin) single-text user frames, rejects a Stop-hook body that carries a second `[label]: ` block, and emits `TurnEvent::GoalCheck { objective, reason }`.
- A check counts only when its label names the thread's current objective, matching either the exact objective or Orca's shortened `<first 500 UTF-16 units>… [+N chars]` label. A wrong-objective check moves nothing. A check on a cleared thread is dropped.
- A matching check increments the persisted `goal_checks`, replaces `goal_last_check` with the newest reason, keeps the status (active, paused, blocked, usage-limited, budget-limited), and reopens a completed goal to active with the same clock continuity as a resume. The check-in reason is capitalized and gets a trailing period; Stop-hook reasons keep their text.
- The runtime forwarder persists each check once for every host (TUI, headless serve, `baton exec`); the TUI reloads the stored thread row instead of counting again.
- A new objective and a clear reset `goal_checks` to 0 and `goal_last_check` to null. Re-setting the same objective (pause, resume, a provider status frame) keeps both. Schema 40 adds `goal_checks` and `goal_last_check`; a fork copies both.
- `goal_checks` and `goal_last_check` are exposed on `thread-config`, `threads`, `thread-goal`, `status --json`, `baton status`, MCP thread status, and host commands. The `goal_check` exec event carries `objective`, `reason`, `schema_version`, and `thread_id`.
- The TUI status bar appends `, 1 check` or `, N checks` to the goal label; `/status` prints `goal checks: N` and `last goal check: ...`; the `/goal` picker appends `| 1 check` to its current line and draws a `last goal check:` row.
- The extension banner shows `1 check` or `N checks` beside the elapsed clock and a collapsible `Last goal check` section when the goal has a last check; the two fields survive a `thread-config` response that omits them and update when it returns them.

## How to get to it (user POV)

Run a Claude thread with a goal. When Claude's Stop hook or `/goal` check-in fires, the status bar adds `1 check`, `/goal` and `/status` show the newest reason, and the extension banner shows the count and, on expand, `Last goal check`. A check named for another objective is ignored; a check after Claude marks a goal complete reopens it to active.

## Driving it with the PTY/CLI harness

```sh
cargo test --locked --lib a_goal_check_counts_only_for_the_current_objective
cargo test --locked --lib a_goal_check_accepts_orca_shortened_label
cargo test --locked --lib a_goal_check_reason_is_sanitized_and_bounded
cargo test --locked --lib a_goal_check_in_names_the_objective_and_reason
cargo test --locked --lib stop_hook_feedback_becomes_a_goal_check_unless_another_hook_rode_along
cargo test --locked --lib injected_goal_check_frames_become_one_goal_check_event
cargo test --locked --lib goal_check_frames_must_be_injected_single_text_root_frames
uv run python .agents/skills/verify-baton/scripts/goal_check_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

The probe configures a fake Claude command override, sets `/goal ship the parser` in the real TUI, and drives six turns: a check-in for the objective, a wrong-objective check, a matching Stop-hook check, a non-injected frame, a matching check after restarting the TUI on a stored complete goal, and a check for a new objective after `/goal write the docs`. It proves the stored count and last reason, that the wrong-objective and plain frames leave them untouched, that the complete goal reopens to active while the count reaches 3, that the new objective resets to 0 and the next check counts from 1, and that the status bar, `/status`, and `/goal` show the same values. It writes evidence under `local_docs/verification/evidence/goal-check-<suffix>/`.

## Gotchas

- The check-in reason is normalized like Orca: one trailing colon or period is dropped, the first character is capitalized, and a period is appended. Stop-hook feedback keeps its text and may span lines; a second `[label]: ` hook line rejects the whole frame.
- Only a root frame counts. A child tool-use frame or a frame with more than one content block is ignored.
- The check never changes the clock except through the existing complete-to-active reopen; a paused, blocked, or limited goal stays in that status after a check.
- The runtime forwarder counts once. The TUI's `GoalCheck` handler only reloads the thread row; counting there as well would double-count.
- The formal gate is `goal-check-state-machine`: 87,841 generated / 3,780 distinct states at depth 7, with nine caught mutants.
