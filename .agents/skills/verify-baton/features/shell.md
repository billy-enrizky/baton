# Shell command

## Sub-features
- A composer line that starts with `!` enters Shell mode and runs one command in the current thread working directory. The line is not sent to the harness and does not create a thread.
- The composer border, `!` glyph, status line, and footer name Shell mode. File mentions and slash completion stay off so shell syntax remains literal; Esc leaves the mode.
- stdout and stderr are captured together, sanitized for terminal control sequences, and capped at 64 KB. The result is marked truncated when the cap is reached.
- The command runs on a background thread with a 60-second timeout. The TUI stays responsive and shows the running command in the same thread transcript.
- The transcript keeps `shell | !<command> | exit N` and the output after the previous messages. `/clear` removes the block.
- The event carries its originating thread id, so switching tabs cannot move a late result into another thread.
- One command runs at a time; a second `!` line is refused with a notice.
- A prompt snippet whose body starts with `!` runs through the same shell path after `{{args}}` and `{{cwd}}` expand. The snippet is not submitted to the harness.

## How to get to it
Type `!printf 'hello\n'` and press Enter.

## Proof
- `shell::tests::runs_and_captures_stdout_stderr_and_exit_code`
- `shell::tests::output_is_bounded_and_marked`
- `shell::tests::a_hung_command_times_out_and_is_killed`
- `shell::tests::control_sequences_are_sanitized`
- `tui::tests::shell_command_runs_in_the_background_and_renders`
- `tui::tests::shell_mode_names_the_current_thread_and_suppresses_completions`
- `tui::tests::leaving_shell_mode_clears_the_indicator`
- `tui::tests::a_shell_result_is_ignored_after_switching_threads`
- `tui::tests::shell_command_needs_a_command`
- `tui::tests::a_shell_snippet_runs_the_shell_path`
- PTY: `.agents/skills/verify-baton/scripts/shell_mode_probe.py --binary target/debug/baton`. It checks the Shell mode footer before Enter, the `shell | !printf SHELL_MODE_OK` row and output after Enter, and that the store still has the same thread count.

### Formal
```sh
JAVA_HOME=/opt/homebrew/opt/openjdk@21 PATH=/opt/homebrew/opt/openjdk@21/bin:$PATH \
  TLA2TOOLS_JAR=/path/to/tla2tools.jar \
  bash local_docs/verification/shell-event-state-machine/run.sh
```

`shell-event-state-machine` covers start, tab switch, matching completion, stale completion, and cross-thread completion. It checks `RunningMatchesRequests`, `CompletionNeverAhead`, `OutputThreadIsCurrent`, and `OutputRequestCompleted`; the `ApplyStale`, `CrossThread`, and `ClearStale` mutants fail their named invariants.

## Gotchas
- This is not an interactive terminal. Commands that need a TTY, such as editors or pagers, are not supported yet.
- The child runs in its own process group and is killed by the shared timeout helper. Baton records no provider process row for it.
- The output is not added to the provider context. Copy what you need into the next prompt.
- A shell result stays with the thread that started it. A tab switch does not move it into the newly selected thread.
