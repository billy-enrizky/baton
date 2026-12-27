# Tidy shell command rows

## Sub-features
- A collapsed `shell` tool row shows what the command runs, not its setup. `tidy_command` skips leading comments, plain `set` lines, continuation-only lines, whole plain assignment lines, and plain `cd` chains; joins backslash line continuations; reads backtick, quoted, and `$(...)` setup values whole; reads backslash and Windows `cd` paths including a trailing backslash before `;` or `&&`; and keeps a setup-only script's first line.
- The TUI strips a harness shell launcher and its outer quotes first, then applies the tidy rules to the row text. An expanded row keeps the launcher-stripped full command and the structured input table, and the stored tool message stays raw.
- Non-shell tool details are untouched. An already-tidied detail from the Codex, ACP, or OpenCode adapter passes through the same rule unchanged.

## How to get to it (user POV)
Run a shell tool call whose command starts with setup such as `cd /repo &&`, `set -euo pipefail`, a comment, a plain assignment, or a backslash continuation. The collapsed row shows the real command on one line; Ctrl+T expands the row to the full command and its arguments.

## Proof
- `adapters::tests::a_tidy_command_drops_a_leading_cd_and_assignments`
- `adapters::tests::a_tidy_command_keeps_quoted_paths_and_values_whole`
- `adapters::tests::a_tidy_command_returns_setup_only_text_unchanged`
- `adapters::tests::a_tidy_command_keeps_only_the_first_non_blank_line_after_setup`
- `adapters::tests::a_tidy_command_skips_comments_and_set_lines`
- `adapters::tests::a_tidy_command_reads_backtick_values_whole`
- `adapters::tests::a_tidy_command_joins_continued_setup_lines`
- `adapters::tests::a_tidy_command_reads_backslash_paths_and_windows_cd`
- `adapters::tests::a_tidy_command_keeps_the_first_assignment_of_an_assignment_only_script`
- `tui::tests::a_collapsed_shell_row_tidies_setup_lines_like_orca`
- `tui::tests::an_expanded_shell_row_keeps_the_full_command`
- `adapters::acp::tests::a_generic_tool_row_keeps_its_full_command_for_the_expanded_view`
- PTY: `.agents/skills/verify-baton/scripts/tidy_command_probe.py --binary target/debug/baton`. It drives a fake Claude harness through ten setup shapes in one turn, requires every exact `✓ shell` row, forbids the raw setup text, and rejects an extra or raw shell row. The fixed binary passes 22/22; the previous `7e70ff24` binary passes 4/22 and fails the eighteen behavior checks.
- Differential: an ephemeral Rust example and Node script ran 20,951 curated and generated commands through both Baton's `tidy_command` and Orca's pinned `nativeChatTidyCommand` at `b8a6a986a8` with zero mismatches (2026-12-26).

## Gotchas
- The stored `✓ shell ...` message keeps the raw label, so the rule is presentation only; a reload re-applies it through the same `tool_row_lines` path.
- Only rows whose tool name is `shell` use the tidy path. Non-shell rows keep their detail text as sent.
- An expanded row is the disclosure for the full command: collapsing is the only place the setup lines are hidden.
