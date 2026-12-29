# Antigravity

## Sub-features
- The CLI is `agy`; baton spawns `agy acp --gemini-dir <profile> --app-data-dir antigravity-acp`
- The ACP server requires an explicit `authenticate` with `gemini-api-key` on a fresh profile
- The model is a config family selected with `session/set_config_option` (`configId: "model"`), not `session/set_model`
- The host `~/.gemini/antigravity-cli/settings.json` model supplies the default when Baton has no explicit default. A model pick naming that family without a level or explicit effort inherits the configured `-low`, `-medium`, `-high`, or `-xhigh` suffix. Known display labels such as `Gemini 4 Carbon (High)` map to canonical model ids and levels; unknown labels and malformed levels are ignored rather than sent as a family
- The catalog advertises leveled ids such as `gemini-4-neon-xhigh`. A picked level is written to the session's own `thought_level` select, whose id and opening value are read from the `session/new` response (`thinking_level` today). The first captured opening value wins, because a resume response reports the current state, which can be the level Baton itself applied. A family picked without a level restores the opening value only when a level was applied. A missing option, a refused value, or an unreported opening value produces a notice and the turn continues
- The catalog depends on the auth mode. A subscription profile reports `gemini-4-neon`, `gemini-4-carbon`, `gemini-4-hydrogen`, the orchestrator families, and `claude-opus-5-5`/`claude-sonnet-5-5`. An API profile reports the Gemini API names, including `gemini-3.7-flash`
- `session/new` returns the model `currentValue` and the live option list. `/model` reads that list, so it never offers a family the server rejects
- `apiKeyEnv` names the variable baton reads; the child receives `GEMINI_API_KEY`
- `apiBaseUrl` maps to `GOOGLE_GEMINI_BASE_URL`; it is the endpoint root, not the OpenAI `/v1` base
- ACP `usage_update` frames report `used` tokens and a positive `size`; Baton maps them to the context used and window, so `/context` and the 80 percent composer warning work for this harness
- ACP tool rows keep the title and kind announced by the start call when a later `tool_call_update` carries only status and output. An execute row shows a live output tail, the latest stream wins, nested sibling blocks combine, a status-only completion keeps the last output, content text is used when raw output is only an exit code, and the title, command, and output are sanitized before they reach the terminal.
- A subscription login reports account quota through `agy usage --json`. Baton copies the isolated OAuth token into a private usage home, runs the command with a 20-second limit, and maps every Gemini and Claude/GPT bucket to a named window. API-key billing returns no account quota. The command requires Antigravity 1.5.22 or newer.
- Baton inherits the global MCP configuration into its isolated Antigravity profile before the next `agy acp` start. A missing global file removes only a matching dangling Baton link. A directory or profile-owned file at the profile path is never replaced.
- ACP `fs/read_text_file` is advertised read-only: relative paths resolve against the active session workspace, canonical paths must stay inside it, and reads are bounded to 8 MiB of UTF-8 text with optional line and limit. If an idle `state_update` settles the foreground turn before `session/prompt` returns, the open prompt keeps its session and workspace available for late reads until the reply arrives.
- An `agy` exit fails the active turn, rejects pending client requests immediately, cancels an open question, and forces a fresh runtime on the next turn
- A turn that emits output and then `usage_update` but never receives `session/prompt` or an idle `state_update` is checked after 10 seconds against the session's own `antigravity-acp/conversations/<id>.db`. It retires only when the newest step after the prompt baseline is a done planner response with no tool calls, then recycles the runtime. Without that proof the turn stays open, so a usage frame alone cannot complete a turn.
- `baton import` and `/sessions antigravity` read the user's Gemini home (`GEMINI_HOME` or `~/.gemini`). They scan `antigravity-cli`, `antigravity-ide`, and `antigravity`, each with `history.jsonl` and `brain/<id>/.system_generated/logs/transcript.jsonl` (or `transcript_full.jsonl`). User records unwrap `<USER_REQUEST>`; assistant records are `MODEL` + `PLANNER_RESPONSE`. A duplicate conversation across roots keeps the newest transcript.
- A stored Antigravity id may not exist in Baton's isolated profile, and an IDE id is a reference rather than a CLI session. A turn with a stored id tries `session/resume`, then `session/load`, then `session/new`; the fresh id replaces the stored one.
- `agy` retries a failed model call without an ACP update, so a turn can spin with no sign of the retry. Baton polls the `--log-file` path the runtime passes to `agy` every 500 ms while the turn runs, parses the `machine_generate.go` `Run: attempt N failed (detail), retrying in <delay>` line, classifies the detail as rate limited (429, RESOURCE_EXHAUSTED, too many requests), server error (503, 529, unavailable, overloaded, no capacity), connection dropped (EOF, reset, timeout, TLS, DNS), or temporary error, and emits a `RetryActivity` line with the attempt and next delay that the TUI renders as `↻ <kind>; retrying  attempt N, next try in <delay>: <detail>`. Only bytes appended after the turn started are read, a partial line waits for its newline, and a rewritten (shrunken) log restarts from zero.

## How to get to it (user POV)
```sh
baton exec -p antigravity "Reply with exactly AGY_OK"
```

## Driving it with the PTY/CLI harness
```sh
CODEX_API_KEY=... .agents/skills/verify-baton/scripts/antigravity_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe writes a throwaway config with `mode: "api"`, `apiKeyEnv: "CODEX_API_KEY"`, the API root URL, and `gemini-3.7-flash`, runs one turn, and passes only when the reply is `AGY_OK`, the phase is completed, the error is null, exit is 0, and `baton ps --json` is empty. It spends one small Gemini turn.

## Proof
- `adapters::acp::tests::acp_command_output_combines_stdout_and_stderr`
- `adapters::acp::tests::acp_command_output_keeps_stdout_and_stderr_tails`
- `adapters::acp::tests::acp_command_output_merges_byte_stdout_with_stderr`
- `adapters::acp::tests::acp_command_output_keeps_split_tails_when_output_for_prompt_is_empty`
- `adapters::acp::tests::acp_command_output_keeps_split_tails_inside_a_result`
- `adapters::acp::tests::acp_command_output_keeps_wrapped_byte_split_tails`
- `adapters::acp::tests::acp_command_output_keeps_split_tails_in_separate_content_blocks`
- `adapters::acp::tests::acp_command_output_keeps_stderr_with_output_for_prompt`
- `adapters::acp::tests::acp_command_output_collects_nested_tails_from_sibling_blocks`
- `adapters::acp::tests::acp_command_output_keeps_the_latest_stream_in_an_array`
- `adapters::acp::tests::acp_wrapped_byte_stdout_keeps_stderr`
- `adapters::acp::tests::a_partial_tool_update_keeps_a_string_command`
- `adapters::acp::tests::a_status_only_completion_keeps_the_last_output`
- `adapters::acp::tests::combined_split_tails_are_not_capped_twice`
- `adapters::acp::tests::a_partial_tool_update_uses_the_remembered_title_and_kind`
- `adapters::acp::tests::a_command_detail_sanitizes_and_caps_the_command`
- `adapters::acp::tests::a_long_command_title_is_sanitized_capped_and_not_repeated`
- `adapters::acp::tests::a_pending_command_already_named_in_the_title_keeps_the_fallback`
- `adapters::acp::tests::a_running_command_shows_output_and_reads_content_when_only_an_exit_code_remains`
- `adapters::acp::tests::a_search_names_its_output_and_a_fetch_keeps_the_agent_title`
- `adapters::tests::output_tail_strips_osc_and_dcs_sequences`
- `scripts/acp_command_output_probe.py`, 19/19 at `48bf4c2f` in `acp-command-output-1797652931` with the 55-line viewport and the release 0.4.354 negative control
- `adapters::acp::tests::antigravity_retry_log_lines_classify_limits_overloads_and_connections` and `adapters::acp::tests::antigravity_retry_log_reads_only_new_lines_and_survives_a_rewrite`
- `scripts/antigravity_turn_retry_probe.py` writes the two retry lines to the `--log-file` path while the fake `agy` holds the turn open and requires the `server error; retrying` line with attempt 1 and the `rate limited; retrying` line with attempt 2 on screen, then the reply and a cleared retry line; evidence lands under `local_docs/verification/evidence/antigravity-turn-retry-*`
- `scripts/antigravity_model_level_probe.py` drives `/model` to `gemini-4-neon-xhigh`, proves a `-m gemini-4-neon` pick inherits the host-configured `gemini-4-neon-xhigh` level, proves an unpicked turn applies the configured model and level, and proves `Gemini 4 Carbon (High)` works for both a picked family and an unpicked turn; 24/24 on the fixed build at `antigravity-model-level-1798077951`, and the previous binary fails only the four label checks at `/tmp/baton-agy-label-negative/antigravity-model-level-1798078059`
- `models::tests::antigravity_display_labels_map_to_ids_and_levels`, `models::tests::antigravity_inherits_a_configured_level_only_for_the_same_family`, `harness_config::tests::antigravity_settings_read_the_model_mode_and_tool_preset`, `config::tests::effective_model_source_distinguishes_baton_harness_and_fallback`, and `runtime::tests::antigravity_picked_family_inherits_the_configured_level`
- `local_docs/verification/acp-effort-state-machine`, 2592 distinct states and eight caught mutants
- `adapters::acp::tests::acp_usage_updates_report_used_and_context_size`
- `tui::tests::an_acp_context_used_event_updates_the_cached_usage`
- `tests/acp_adapter.rs::an_acp_agent_exit_fails_the_turn_and_restarts_cleanly`
- `adapters::acp::tests::an_exited_runtime_cancels_pending_interactions`
- `adapters::acp::tests::client_file_reads_resolve_relative_paths_and_line_limits`
- `adapters::acp::tests::client_file_reads_reject_paths_outside_the_workspace`
- `adapters::acp::tests::client_file_reads_resolve_symlinks_before_containment`
- `adapters::acp::tests::client_file_reads_reject_binary_and_non_utf8_files`
- `adapters::acp::tests::client_file_reads_reject_files_over_the_size_limit`
- `adapters::acp::tests::retained_prompt_workspaces_use_the_newest_prompt_for_a_session`
- `tests/acp_adapter.rs::acp_client_file_reads_use_relative_cwd_and_advertise_read_only`
- `tests/acp_adapter.rs::a_prompt_that_idles_keeps_its_session_for_late_client_file_reads`
- `scripts/acp_prompt_retention_probe.py`
- `antigravity_profile::tests::links_user_mcp_config_when_profile_placeholder_is_empty`
- `antigravity_profile::tests::keeps_a_profile_owned_mcp_config`
- `antigravity_profile::tests::copies_user_mcp_config_when_symlinks_are_disabled`
- `antigravity_profile::tests::does_nothing_when_user_mcp_config_is_missing`
- `antigravity_profile::tests::leaves_a_directory_at_the_profile_path`
- `antigravity_profile::tests::removes_a_dangling_link_when_the_user_config_disappears`
- `antigravity_profile::tests::replaces_a_wrong_profile_symlink`
- `local_docs/verification/antigravity-mcp-profile-state-machine`, 36 generated states, 24 distinct states, and four caught mutants
- `antigravity_usage::tests::parses_grouped_windows_and_ignores_the_epoch_reset`
- `antigravity_usage::tests::an_api_key_has_no_account_quota`
- `antigravity_usage::tests::command_output_reaches_the_parser_and_an_old_cli_is_named`
- `tui::tests::limits_render_named_provider_windows`
- `tests/acp_adapter.rs::antigravity_reads_limits_from_the_usage_command`
- `scripts/antigravity_limits_probe.py`
- `local_docs/verification/antigravity-usage-credential-state-machine`, 12 generated states, 7 distinct states, and three caught mutants
- `scanner::tests::antigravity_scan_reads_the_history_workspace_and_user_request`
- `scanner::tests::antigravity_scan_skips_a_session_without_a_user_turn`
- `scanner::tests::antigravity_scan_reads_the_ide_history_root`
- `scanner::tests::antigravity_scan_dedupes_a_conversation_across_roots`
- `scanner::tests::recent_sessions_with_native_lists_antigravity_and_skips_imported`
- `scripts/sessions_picker_probe.py`, 19 checks including both roots, the IDE row, and the import
- `tests/acp_adapter.rs::a_lost_acp_session_starts_a_fresh_one`
- `local_docs/verification/acp-session-fallback-state-machine`, 19 generated states, 11 distinct states, and the stale-session, release-early, and failure-keeps-lease mutants
- `local_docs/verification/acp-client-file-state-machine`, 82 generated states, 9 distinct states, and the release-retained-session mutant
- `adapters::acp::tests::a_silent_antigravity_turn_finishes_from_its_native_trajectory_and_recycles`
- `adapters::acp::tests::a_silent_antigravity_turn_without_native_proof_stays_open`
- `adapters::acp::tests::antigravity_planner_proof_requires_a_new_final_step_without_tool_calls`
- `local_docs/verification/antigravity-silent-reply-state-machine`, six caught mutants

## Gotchas
- The base URL is the host root. `agy` appends `/v1beta/models/...`; adding `/v1` returns HTTP 404.
- `gemini-3.8-flash` is not available to the API key even though it appears in the catalog. `gemini-3.7-flash` works and resolves to a thinking variant.
- A fresh ACP profile answers `Authentication required` until the client sends `authenticate {methodId: "gemini-api-key"}`. A stored OAuth profile needs no authenticate call.
- Do not use `session/set_model` with an Antigravity `-high` id; the server silently keeps its default. Use the family with `session/set_config_option`.
- The user's `~/.gemini` profile is not used; baton keeps an isolated profile under `~/.baton/antigravity/gemini`. The one exception is MCP configuration: when `~/.gemini/config/mcp_config.json` is a file and the isolated profile has no MCP file of its own, baton links the global file into the profile. A nonempty profile-owned file is preserved. On Windows, baton copies the file instead of linking it.
- `settings.json` is read only as a bounded regular non-symlink file through `read_antigravity_harness_config`; the model may be an id with an optional `-low`, `-medium`, `-high`, or `-xhigh` suffix or a known display label. Unknown labels and malformed levels are ignored rather than sent as a family.

## Permission modes

Baton applies its permission mode to the ACP session before the prompt. Baton asks `session/set_config_option` first for every ACP harness, which is ACP's preferred shape, then falls back to `session/set_mode`. Antigravity uses `configId: "mode"` with the live ids `default`, `accept-edits`, `auto` for bypass, and `plan`; other ACP harnesses use the Baton ids. An explicit non-default mode fails closed when neither request shape can apply it, so a requested permission level is never silently downgraded. Default tolerates an agent with no mode methods when no non-default mode is known. Baton remembers the last mode per session from setup, resume, and mode-update frames; if a non-default mode was active and the default reset fails, the turn is refused. The mode memory survives an ACP runtime restart; a full process restart relies on the resume response. On the config-option path, a reported value must match the request; plan mode fails if no value is reported. The `session/set_mode` path is trusted on a successful response because that response carries no mode value. An interrupt during mode selection returns before the prompt. The config shape has a 250 ms timeout and the set-mode fallback has 500 ms. A config response that succeeds without reporting the requested mode falls through to `set_mode`; two silent shapes mark the mode unknown and fail closed. Three real TUI runs measured 498, 424, and 426 ms, a 426 ms median.

Proven by `antigravity_plan_mode_is_applied_and_verified`, `antigravity_plan_mode_fails_closed_when_refused`, `antigravity_non_default_modes_use_the_live_ids`, `antigravity_plan_mode_rejects_a_mismatched_mode_report`, `antigravity_plan_mode_rejects_a_missing_mode_report`, `grok_plan_mode_falls_back_to_set_mode`, `grok_plan_mode_prefers_the_config_option`, `a_silent_config_option_falls_back_within_one_second`, `two_silent_mode_shapes_fail_closed_within_one_second`, `grok_plan_mode_retries_set_mode_after_a_missing_config_report`, `grok_plan_mode_retries_set_mode_after_a_mismatched_config_report`, `a_default_reset_fails_closed_after_a_permissive_mode_was_applied`, `a_resumed_permissive_session_refuses_a_failed_default_reset`, `a_restarted_runtime_keeps_a_permissive_session_guard`, `an_interrupt_during_mode_selection_sends_no_prompt`, `grok_explicit_mode_fails_closed_when_refused`, `grok_default_mode_tolerates_a_mode_refusal`, and `local_docs/verification/acp-mode-state-machine`, which covers 74 distinct states and six mutants. A real Antigravity plan turn logged `mode set to plan`, ran only a read-only `ls`, and created no requested file.
