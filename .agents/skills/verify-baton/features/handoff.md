# Cross-provider handoff

## Sub-features
- A turn that switches harness attaches a handoff of the turns the target provider has not covered, capped at 24,000 characters. The store walks backward from the newest unseen row and stops at the budget plus an 8,000-character margin, so a long thread never loads every old tool row. The newest real user instruction is always kept even when it sits outside that window, a bare `/compact` is never conversation, and the payload marks the total omitted count. Configured secrets are redacted before the payload leaves the thread.
- The TUI previews the payload when the target harness or the target profile differs from the last stored turn. Enter sends with it, `n` sends without it, and Esc returns to the composer.
- A lost native session on the same harness and profile sends immediately and the runtime builds the handoff without a preview. Neither the provider nor the account changed.
- On a terminal, `baton exec` prints the payload and asks `[y]es with handoff, [n]o handoff, [c]ancel`. Empty or unknown input cancels, so an accidental Enter never sends a turn.
- `baton exec --yes` skips the question and sends with the handoff. `--no-handoff` sends the raw prompt. `--preview-handoff` prints the payload and exits without sending.
- A new thread has no prior turns, so it never shows a handoff. A provider session that covered every prior turn also has nothing to preview.
- The TUI and CLI use `handoff::preview_from_store`, so the unseen-turn filter, redaction, intro, git status, and skill dispatch cannot drift.

## How to get to it (user POV)
Switch a thread to a different harness, or run `baton exec -t <thread> -p <other-harness> "prompt"` on a terminal. Inspect the preview and answer `y`, `n`, or `c`. In a script, pass `--yes`, `--no-handoff`, or `--preview-handoff` so the command never waits for input.

## Same-harness submit proof

```sh
uv run --no-project python scripts/submit_sync_probe.py --binary target/debug/baton
```

The probe seeds a stored thread with two Codex messages and no Codex session. It puts a fake `git` on PATH that sleeps five seconds on `status`, sends `next`, and requires `Thinking` within 1,000 ms. The installed 0.4.91 binary showed a handoff preview at 5,251 ms; the fixed build showed `Thinking` at 132 ms.

For the profile boundary, run `uv run --no-project python scripts/profile_preview_probe.py --binary target/debug/baton`. It seeds a completed Codex turn under profile `work`, pins the thread to `personal`, sends `next`, and requires the real TUI to show `handoff preview` and `go to codex`.

## Unit proof
```sh
cargo test --locked --lib handoff
cargo test --locked --test core exec_preview_handoff_prints_the_redacted_payload_without_running_a_turn
```

- `preview_redacts_unseen_turns_and_uses_the_resume_intro` proves the covered-turn filter, redaction, resume intro, and prompt-once shape.
- `preview_returns_none_when_every_turn_is_covered` proves a fully covered session has nothing to preview.
- `a_long_thread_window_keeps_the_latest_instruction_without_loading_every_row` builds 2,002 unseen rows, proves fewer than 60 load, keeps the newest reply and the older instruction, reports omissions, and still redacts a configured secret. On a synthetic 20,000-message thread, two 10-run samples measured median 13.3ms and 16.4ms versus 80.6ms and 210.6ms for the former whole-history path in the same debug build, with worst p95 60.0ms versus 289.2ms.
- `a_terminal_row_does_not_hide_an_unseen_conversation_row` proves a newer turn 0 shell row cannot hide an unseen conversation row.
- `handoff_answers_are_explicit_and_empty_cancels` proves `y`/`yes`, `n`/`no`, and the cancel default.
- `exec_preview_handoff_prints_the_redacted_payload_without_running_a_turn` runs the binary, proves the payload is redacted, and proves the thread still has only its original messages.

## Gotchas
- `--preview-handoff` conflicts with `--json`, `--stream-json`, and `--no-handoff`. `--yes` conflicts with `--preview-handoff`.
- The payload goes to stderr on the interactive path and stdout on the preview path. The prompt reads one line from stdin.
- A non-interactive exec sends with the handoff by default. The flags are the script controls.
- The rate-limit and model-catalog notices may share the terminal with the prompt; the prompt is the last line and flushes before reading.
