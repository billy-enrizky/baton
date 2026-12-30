# Prompt suggestions

## Sub-features
- `promptSuggestions: true` in `~/.baton/config.json` turns on the predicted next prompt for Claude, Codex, and every ACP harness. It is off by default because it costs one extra model request after each completed turn.
- The runtime sets the per-turn `prompt_suggestions` flag only for a human submission. Delegated worker threads, retries, auto-continue after an interrupted exit, limit resumes, scheduled runs, manual schedule triggers, automatic resumes, and compact turns all run with it off, because nobody is typing in those turns.
- Claude: the adapter adds `--prompt-suggestions true` only when the option is on for that turn. After an ok `result` frame the adapter keeps stdin open for a bounded five-second window (150 ms under `#[cfg(test)]`) and reads the `prompt_suggestion` frame the CLI writes after the result. A turn with no frame settles when the window closes. An error result settles immediately with no window, and a `prompt_suggestion` frame is ignored when the option was off for that turn.
- Codex: after an ok turn with the option on, the adapter spawns a best-effort `thread/sample` request with `threadId`, `expectedTurnId` (the native turn that just completed), `turnTrigger: "automation"`, `effort: "low"`, and the shared `PROMPT_SUGGESTION_INSTRUCTION` text, with no `stream`. `text` from the response goes through `offerable_prompt_suggestion` and is delivered through the runtime's late-event forwarder, so it is redacted like an in-turn event. A server error or a ten-second timeout emits nothing. Each adapter remembers the newest turn begun per thread, so a sample that resolves after a newer turn for the same thread started is dropped.
- ACP: when `promptSuggestions` is on when the adapter is built, the initialize handshake advertises `clientCapabilities.session.promptSuggestions: {}` (the capability is fixed per process, so a config change applies to the next process). While a turn whose `prompt_suggestions` flag is on is open, a `session/update` with `sessionUpdate: "prompt_suggestions_update"` replaces the suggestion list: the first suggestion whose `prompt` blocks are all `type: "text"` is joined and filtered through `offerable_prompt_suggestion`. An update with nothing offerable sends an empty text, which withdraws the stored suggestion. An update queued before the prompt (a replay) is dropped by the stale-update flush.
- `offerable_prompt_suggestion` filters the text before it reaches the TUI: the trimmed suggestion must contain a letter or digit, must not start with `Delegated task`, must not look like a pull request watch update (`Update on pull request #<digits>` followed by ` (`, `,`, or `:`), must not echo the prompt itself (behind an optional `Ultrathink:` prefix), and must not start with an attachment marker (`[image: ` or `[file: `).
- The TUI stores one suggestion per thread. An empty composer shows it in muted italic in place of `Ask anything`, with the hint `tab accepts the suggested prompt; esc dismisses it; type to replace`. An empty `TurnEvent::PromptSuggestion` text withdraws the stored suggestion.
- Tab accepts the suggestion into an empty composer and puts the caret at the end. A non-empty draft is never rewritten, and Tab continues to cycle tabs when no suggestion is offered.
- Esc dismisses an offered suggestion before priming rewind: the placeholder returns to `Ask anything` and the notice says `suggestion dismissed`. A second Esc primes rewind as before.
- Typing hides the suggestion without discarding it; clearing the draft shows it again. Starting the next turn, or a failed turn, clears the stored suggestion. A suggestion never joins the transcript and is never executed as a slash command.
- `TurnEvent::PromptSuggestion` is scrubbed for configured secrets like every other event (including on the late path) and appears in `--stream-json` output as `{"type":"prompt_suggestion","text":"..."}`.

## How to get to it (user POV)
Put `"promptSuggestions": true` in `~/.baton/config.json`, start Baton on Claude, Codex, or an ACP harness, and send one short prompt. After the reply, the empty composer shows the predicted next prompt. Press Tab to accept it into the draft, or Esc to dismiss it.

## Driving it with the PTY/CLI harness
```sh
uv run python .agents/skills/verify-baton/scripts/prompt_suggestion_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
uv run python .agents/skills/verify-baton/scripts/prompt_suggestion_providers_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
uv run python .agents/skills/verify-baton/scripts/prompt_suggestion_gate_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

`prompt_suggestion_probe.py` is zero-cost. A fake `claude` writes its argv to a log, answers each prompt line with an `assistant` frame and a `result` frame, and, only when `--prompt-suggestions` is in argv, writes a `prompt_suggestion` frame 0.3 s later while holding stdin open. Leg 1 sets `promptSuggestions: true` and requires the suggestion in the empty composer, the Tab/Esc hint, Tab filling the draft, Esc clearing the draft and re-offering the suggestion, Esc dismissing it to `Ask anything` with `suggestion dismissed`, a second turn clearing the old offer and showing a fresh suggestion, and the flag reaching the harness. Leg 2 runs without the setting and requires no suggestion and no flag.

`prompt_suggestion_providers_probe.py` is zero-cost too. Its Codex leg runs a fake `codex app-server` that answers `thread/sample`; it requires one sample request with the native thread and turn ids, `turnTrigger: "automation"`, `effort: "low"`, the T3 instruction, and no `stream`, then the suggestion in the composer, Tab/Esc behavior, and a second turn naming `turn-2`; with the setting off it requires no sample request and no suggestion. Its ACP leg runs a fake configured agent that advertises the capability and sends `prompt_suggestions_update`; it requires `clientCapabilities.session.promptSuggestions == {}` at initialize, the offered suggestion (skipping a non-text candidate), Tab/Esc behavior, and that an update echoing the prompt withdraws the suggestion; with the setting off the capability is absent and no suggestion appears.

`prompt_suggestion_gate_probe.py` is zero-cost too. It uses a fake `codex app-server` that fails one `FAIL_ONCE` turn and answers `thread/sample`. In the retry leg the real TUI opens the retry picker, confirms the failed turn, requires `RETRY_DONE` with no sample request and no suggestion, then sends a fresh human turn and requires exactly one sample request and its offered suggestion. In the scheduled leg it creates a thread, adds a schedule, makes the schedule due in the isolated store, runs `baton serve`, and requires the scheduled turn to start with no sample request while the run records as submitted. In the resume leg it seeds a due `pending_resumes` row, runs `baton serve`, and requires the stored prompt to start with no sample request and the pending row to clear.

## Gotchas
- Claude CLI `--prompt-suggestions` requires `--print` and `--output-format stream-json`, which `-p` and the adapter already pass. The CLI writes the `prompt_suggestion` frame after `result` only while stdin stays open; a probe that closes stdin right after the result sees no suggestion.
- The CLI sends the frame roughly a second after the result on a small local turn; the five-second bound covers a slower model without holding a turn open indefinitely.
- Codex `thread/sample` requires the experimental API, which the adapter already enables at initialize. An older Codex without `thread/sample` answers an error; the sample is best effort and the error emits nothing. The Codex app-server also refuses a sample once the user sends again, so the per-thread latest-turn gate and the server both drop a superseded sample.
- ACP `prompt_suggestions_update` arrives while the prompt turn is open, so the TUI stores it at that moment and the running flag hides it until the turn settles. ACP's update replaces the whole list, so an unofferable list withdraws with an empty text rather than keeping the old suggestion.
- The filter is a scoped port of T3's `offerablePromptSuggestion` and `canSuggestPrompt`: T3 also rejects its attachment-only bootstrap prompt and gates on user-created web or mobile messages plus restart-continuation metadata. Baton rejects delegated workers, retries, auto-continue after an interrupted exit, limit resumes, scheduled runs, manual schedule triggers, automatic resumes, and compact turns; every other TUI or socket submission is treated as a human prompt, and there is no attachment-only bootstrap prompt.

## Proof
- `prompt_suggestion::tests::a_trimmed_suggestion_is_offered`
- `prompt_suggestion::tests::a_suggestion_without_a_letter_or_digit_is_refused`
- `prompt_suggestion::tests::a_delegated_task_or_watch_update_is_refused`
- `prompt_suggestion::tests::a_repeat_of_the_prompt_is_refused`
- `prompt_suggestion::tests::an_attachment_marker_is_refused`
- `prompt_suggestion::tests::the_sample_instruction_matches_t3`
- `adapters::claude::tests::prompt_suggestion_flag_is_added_only_when_enabled`
- `adapters::claude::tests::a_prompt_suggestion_after_the_result_is_emitted_trimmed`
- `adapters::claude::tests::a_prompt_suggestion_is_not_read_when_the_option_is_off`
- `adapters::claude::tests::a_blank_or_echoed_prompt_suggestion_is_not_emitted`
- `adapters::claude::tests::a_turn_settles_when_no_suggestion_follows_the_result`
- `adapters::acp::tests::prompt_suggestions_are_advertised_only_when_enabled`
- `tests/codex_adapter.rs` `a_completed_codex_turn_samples_a_prompt_suggestion`, `a_disabled_codex_turn_never_requests_a_sample`, `a_failed_codex_sample_emits_nothing`, `a_sample_superseded_by_a_newer_turn_is_dropped`
- `tests/acp_adapter.rs` `acp_offers_and_withdraws_a_prompt_suggestion_when_enabled`, `acp_ignores_prompt_suggestions_when_not_advertised`
- `runtime::tests::a_late_prompt_suggestion_reaches_the_tui_redacted`
- `runtime::tests::retries_and_automatic_turns_never_request_prompt_suggestions`
- `serve::tests::fire_due_schedules_submits_and_advances`, `serve::tests::a_due_limit_resume_submits_once_and_removes_the_row`, and `serve::tests::schedule_trigger_runs_now_and_records_a_run`
- `tui::tests::a_prompt_suggestion_fills_an_empty_composer_on_tab_and_shows_in_the_hint`
- `tui::tests::escape_dismisses_a_prompt_suggestion_before_priming_rewind`
- `tui::tests::a_new_turn_clears_the_previous_prompt_suggestion`
- `tui::tests::a_prompt_suggestion_is_hidden_while_a_turn_runs_or_the_draft_has_text`
- `tui::tests::an_empty_prompt_suggestion_withdraws_the_stored_one`
- `scripts/prompt_suggestion_probe.py`, 19/19 at `prompt-suggestion-1798605303-52002`; the pre-change 0.4.411 binary failed 8 checks at `prompt-suggestion-1798605332-53075`
- `scripts/prompt_suggestion_providers_probe.py`, 32/32 at `prompt-suggestion-providers-1798610043-7416`; the pre-change 0.4.412 binary failed 11 of 29 reached checks at `prompt-suggestion-providers-1798610093-8384`
- `scripts/prompt_suggestion_gate_probe.py`, 21/21 at `prompt-suggestion-gates-1798625089-12164`; the pre-change 0.4.414 binary failed 5 checks at `prompt-suggestion-gates-1798624244-90863`
- the `prompt-suggestion-state-machine` gate: 278 distinct states, 682 steps, depth 10, 11 mutants (human, retry, automatic, Claude, Codex, and ACP transitions), and a 7-state 20-arrow chart
