# Prompt suggestions

## Sub-features
- `promptSuggestions: true` in `~/.baton/config.json` turns on the Claude predicted next prompt. It is off by default because the CLI runs an extra model call after every completed turn when `--prompt-suggestions true` is passed.
- The Claude adapter adds `--prompt-suggestions true` only when the option is on for that turn. The runtime leaves it off for delegated worker threads, because nobody types in a worker composer, and the compact turn never asks for one.
- After an ok `result` frame the adapter keeps stdin open for a bounded five-second window (150 ms under `#[cfg(test)]`) and reads the `prompt_suggestion` frame the CLI writes after the result. A turn with no frame settles when the window closes. An error result settles immediately with no window, and a `prompt_suggestion` frame is ignored when the option was off for that turn.
- `offerable_prompt_suggestion` filters the text before it reaches the TUI: the trimmed suggestion must contain a letter or digit, must not start with `Delegated task`, must not look like a pull request watch update (`Update on pull request #<digits>` followed by ` (`, `,`, or `:`), must not echo the prompt itself (behind an optional `Ultrathink:` prefix), and must not start with an attachment marker (`[image: ` or `[file: `).
- The TUI stores one suggestion per thread. An empty composer shows it in muted italic in place of `Ask anything`, with the hint `tab accepts the suggested prompt; esc dismisses it; type to replace`.
- Tab accepts the suggestion into an empty composer and puts the caret at the end. A non-empty draft is never rewritten, and Tab continues to cycle tabs when no suggestion is offered.
- Esc dismisses an offered suggestion before priming rewind: the placeholder returns to `Ask anything` and the notice says `suggestion dismissed`. A second Esc primes rewind as before.
- Typing hides the suggestion without discarding it; clearing the draft shows it again. Starting the next turn, or a failed turn, clears the stored suggestion. A suggestion never joins the transcript and is never executed as a slash command.
- `TurnEvent::PromptSuggestion` is scrubbed for configured secrets like every other event and appears in `--stream-json` output as `{"type":"prompt_suggestion","text":"..."}`.

## How to get to it (user POV)
Put `"promptSuggestions": true` in `~/.baton/config.json`, start `baton --mode single -p claude`, and send one short prompt. After the reply, the empty composer shows the predicted next prompt. Press Tab to accept it into the draft, or Esc to dismiss it.

## Driving it with the PTY/CLI harness
```sh
uv run python .agents/skills/verify-baton/scripts/prompt_suggestion_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe is zero-cost. A fake `claude` writes its argv to a log, answers each prompt line with an `assistant` frame and a `result` frame, and, only when `--prompt-suggestions` is in argv, writes a `prompt_suggestion` frame 0.3 s later while holding stdin open. Leg 1 sets `promptSuggestions: true` and requires the suggestion in the empty composer, the Tab/Esc hint, Tab filling the draft, Esc clearing the draft and re-offering the suggestion, Esc dismissing it to `Ask anything` with `suggestion dismissed`, a second turn clearing the old offer and showing a fresh suggestion, and the flag reaching the harness. Leg 2 runs without the setting and requires no suggestion and no flag.

## Gotchas
- Claude CLI `--prompt-suggestions` requires `--print` and `--output-format stream-json`, which `-p` and the adapter already pass. The CLI writes the `prompt_suggestion` frame after `result` only while stdin stays open; a probe that closes stdin right after the result sees no suggestion.
- The CLI sends the frame roughly a second after the result on a small local turn; the five-second bound covers a slower model without holding a turn open indefinitely.
- The filter is a scoped port of T3's `offerablePromptSuggestion`: T3 also rejects its attachment-only bootstrap prompt and gates on `canSuggestPrompt` (user-created web or mobile message, not resumed, not scheduled, not compacted, not delegated). Baton rejects delegated workers and compact explicitly, and has no attachment-only bootstrap prompt.
- T3 also samples suggestions for Codex through `thread/sample` and advertises `prompt_suggestions_update` over ACP. This slice is Claude only; those harnesses send no suggestion frame yet.

## Proof
- `prompt_suggestion::tests::a_trimmed_suggestion_is_offered`
- `prompt_suggestion::tests::a_suggestion_without_a_letter_or_digit_is_refused`
- `prompt_suggestion::tests::a_delegated_task_or_watch_update_is_refused`
- `prompt_suggestion::tests::a_repeat_of_the_prompt_is_refused`
- `prompt_suggestion::tests::an_attachment_marker_is_refused`
- `adapters::claude::tests::prompt_suggestion_flag_is_added_only_when_enabled`
- `adapters::claude::tests::a_prompt_suggestion_after_the_result_is_emitted_trimmed`
- `adapters::claude::tests::a_prompt_suggestion_is_not_read_when_the_option_is_off`
- `adapters::claude::tests::a_blank_or_echoed_prompt_suggestion_is_not_emitted`
- `adapters::claude::tests::a_turn_settles_when_no_suggestion_follows_the_result`
- `tui::tests::a_prompt_suggestion_fills_an_empty_composer_on_tab_and_shows_in_the_hint`
- `tui::tests::escape_dismisses_a_prompt_suggestion_before_priming_rewind`
- `tui::tests::a_new_turn_clears_the_previous_prompt_suggestion`
- `tui::tests::a_prompt_suggestion_is_hidden_while_a_turn_runs_or_the_draft_has_text`
- `scripts/prompt_suggestion_probe.py`, 19/19 at `prompt-suggestion-1798605303-52002`; the pre-change 0.4.411 binary failed 8 checks at `prompt-suggestion-1798605332-53075`
- the `prompt-suggestion-state-machine` gate: 66 states, 26 distinct, depth 8, six mutants
