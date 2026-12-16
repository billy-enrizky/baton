# Terminal command

## Sub-features
- A composer line that starts with `!` enters Terminal mode and runs one command in the current thread working directory. The line is not sent to the harness or the model context and does not create a thread.
- Terminal mode replaces the whole welcome banner and logo with one centered terminal card. The composer border is titled `Terminal mode`, and the card names the thread, harness, and model. The `!` glyph and footer keep the mode visible while typing. File mentions and slash completion stay off so shell syntax remains literal; Esc leaves the mode. The command always runs in the thread that is already open, including the orchestrator thread.
- stdout and stderr are captured together, sanitized for terminal control sequences, and capped at 64 KB. The result is marked truncated when the cap is reached.
- The command runs on a background thread with a 60-second timeout. The TUI stays responsive and shows the running command in the same thread transcript.
- The transcript keeps a `• Terminal | <mode> thread` header, the command after a `$` prompt, the output behind a `│` gutter, and a colored `✓` or `✗` exit status. The command and result are two adjacent persisted rows with turn 0, so they survive a tab switch and a restart without entering provider context. `/clear` dismisses transient panels and leaves the stored block in place.
- The event carries its originating thread id, so switching tabs cannot move a late result into another thread.
- One command runs at a time; a second `!` line is refused with a notice.
- A prompt snippet whose body starts with `!` runs through the same shell path after `{{args}}` and `{{cwd}}` expand. The snippet is not submitted to the harness.

## How to get to it (user POV)
Type `!printf 'hello\n'` and press Enter.

## Proof
- `shell::tests::runs_and_captures_stdout_stderr_and_exit_code`
- `shell::tests::output_is_bounded_and_marked`
- `shell::tests::a_hung_command_times_out_and_is_killed`
- `shell::tests::control_sequences_are_sanitized`
- `tui::tests::shell_command_runs_in_the_background_and_renders`
- `tui::tests::shell_mode_names_the_current_thread_and_suppresses_completions`
- `tui::tests::shell_command_stays_in_the_orchestrator_thread`
- `tui::tests::leaving_shell_mode_clears_the_indicator`
- `store::tests::terminal_result_rows_are_adjacent_and_stay_out_of_turn_context`
- `tui::tests::a_shell_result_stays_in_its_original_thread`
- `tui::tests::a_duplicate_shell_completion_is_ignored`
- `tui::tests::shell_command_needs_a_command`
- `tui::tests::a_shell_snippet_runs_the_shell_path`
- PTY: `.agents/skills/verify-baton/scripts/shell_mode_probe.py --binary target/debug/baton`. It checks the clean Terminal mode card with no duplicate banner, the orchestrator thread name, the `• Terminal | orchestrate thread` block, the `$` shell prompt, `│ SHELL_MODE_OK` output, `✓ exit 0`, two stored terminal rows, and that the store still has the same thread count.

### Formal
```sh
JAVA_HOME=/opt/homebrew/opt/openjdk@21 PATH=/opt/homebrew/opt/openjdk@21/bin:$PATH \
  TLA2TOOLS_JAR=/path/to/tla2tools.jar \
  bash local_docs/verification/terminal-event-state-machine/run.sh
```

`terminal-event-state-machine` covers start, tab switch, matching completion, stale completion, and duplicate completion. It checks `RunningMatchesRequest`, `CompletionNeverAhead`, `WritesWereStarted`, `PersistToRequestOwner`, `CompletedHasResult`, and `OneResultPerRequest`; the `ApplyStale`, `CrossThread`, `DropCompletion`, and `DoubleApply` mutants fail their named invariants.

## Gotchas
- This is not an interactive terminal. Commands that need a TTY, such as editors or pagers, are not supported yet.
- The child runs in its own process group and is killed by the shared timeout helper. Baton records no provider process row for it.
- The output is not added to the provider context. Copy what you need into the next prompt.
- A terminal result stays with the thread that started it. A tab switch does not move it into the newly selected thread, and reopening the thread restores the block.
