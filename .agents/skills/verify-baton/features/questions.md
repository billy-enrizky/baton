# Provider questions

## Sub-features
- Codex `item/tool/requestUserInput` becomes a question overlay instead of an unhandled server request.
- Claude Code's `AskUserQuestion` tool arrives as a `can_use_tool` control request. Its `questions` array becomes the same overlay, and the answer is returned as an `allow` result carrying `updatedInput.answers` keyed by question text.
- OpenCode 2 sends a `form.created` event mid-turn. Its fields become the same overlay, the reply posts to `/api/session/{session}/form/{form}/reply` with an `answer` map, and a dismissed or unanswerable form is cancelled on the same route.
- Grok ACP `x.ai/ask_user_question` and `_x.ai/ask_user_question` requests use the same overlay. A question without options gets an `OK` row, and answers are keyed by the question text in the xAI response.
- A provider question with `multiSelect` renders checkboxes. Space toggles the highlighted option, Enter submits every checked label in option order, and an empty selection does not submit. A multi-select prompt whose `max_selections` caps it, such as an Antigravity elicitation array field whose `maxItems` is lower than its option count, shows `(up to N)` in its footer and refuses a Space toggle past the cap with `choose at most N option(s)` while keeping the existing picks; custom text that names another offered option is refused the same way with the draft kept, while custom text that names no option rides beside the listed cap.
- The extension question card shows `Choose up to N option(s).` for a capped multi-select prompt, disables unselected option buttons at the cap while keeping picked buttons clickable to deselect, counts custom text that names an offered option toward the cap the same way the host does, and refuses an over-cap payload.
- The extension question card applies the same rules with clicks: an option button's `aria-pressed` reflects membership in the prompt's `selected` list, the custom input shows only `custom`, Submit stays disabled until every prompt has an answer, and the answer payload is a string for a single-select prompt or a `string[]` in option display order plus trimmed custom text for a multi-select prompt.
- Antigravity sends user input as `session/request_permission` with a `toolCallId` that starts with `interaction_`. Those requests use the question overlay, show the provider option labels, and return the selected `optionId`; ordinary permission requests still use the approval overlay.
- One request can carry multiple questions. The TUI walks them one at a time and sends one batched answers map.
- Each question lists its options. Codex and Claude send the selected option's label and trimmed description; the other harnesses keep their own answer format.
- A question with `isOther` shows an `Other (type an answer)` row. Enter opens the custom input, Enter submits it, Shift+Enter or Alt+Enter adds a newline to a multiline answer and keeps editing, and Escape returns to the options. On a terminal that reports key-repeat events, a held Enter (a repeat event) neither submits the current question nor answers the next one.
- A single-line question, such as an Antigravity elicitation free-text field with no string default, folds typed and pasted line breaks to spaces, submits on Shift+Enter and Alt+Enter, and omits the newline hint from its footer. A string field with a string default keeps multiline editing.
- A question with `isSecret` masks the custom input with `*` while keeping the typed answer.
- A child-thread question names the first eight characters of the child thread id.
- The exec JSON stream includes the questions and never includes the responder.

## How to get to it (user POV)

Run a Codex turn that asks a clarifying question, for example from Plan mode or a prompt that asks Codex to request one. The question overlay appears above the composer. Use Up and Down to choose an option and Enter to answer. Choose Other when a custom answer is allowed, type the answer, and press Enter. Multiple questions are shown in order; the turn continues after the last answer. Grok and Antigravity use the same overlay when their ACP agents ask for input. A free-text Antigravity field opens the same overlay as a single-line answer: type and press Enter, or paste text and its line breaks fold to spaces. For a multi-select question, press Space on each option and Enter once.

## Approach

`TurnEvent::QuestionRequest` carries `QuestionPrompt` values and a responder for `Vec<QuestionAnswer>`. Claude `question_control_response` parses `questions`, `options`, and `multiSelect`, emits the overlay, and answers `question_response`, which keys each answer by the question text and joins a multi-select answer into one comma-separated string; each picked option is formatted by `QuestionPrompt::answer_with_description` as the label, an em dash, then the trimmed description, capped at 1024 UTF-8 bytes (1 KiB), while a custom answer stays unchanged, and a dismissed question denies the tool because an `allow` with no answers would hand the model an empty result. Codex `handle_user_input_request` parses `questions`, `options`, `isOther`, `isSecret`, and an optional `multiSelect`, then `question_response` builds the native `{answers:{id:{answers:[...]}}}` result with the same formatter. ACP uses `handle_question_request` for both Grok and Antigravity: Grok builds the xAI text-keyed response, while Antigravity maps the answered label back to exactly one provider `optionId`, refuses an ambiguous or unknown label, and sends a plain string field's free-text answer under the field's own key. The TUI stores a `QuestionState` per request, walks `index`, and `finish_question_answers` either advances to the next question or sends the batch. `question_key` handles the option cursor, Space toggles, and the custom input: Shift+Enter or Alt+Enter appends a newline in a multiline answer, submits a single-line answer, a plain Enter submits the trimmed non-empty answer, and a plain Enter repeat returns early so a held key cannot walk a multi-question card on a terminal that reports key-repeat events. `fold_single_line_break` folds CR, LF, and the Unicode line and paragraph separators to spaces for a single-line prompt, and `handle_paste` routes pasted text into the active custom answer with the same folding. `custom_answer_rows` wraps the typed answer (masked for a secret) under its `answer:` prefix, `custom_answer_view` shows its last five rows behind an `… N earlier lines` marker, `question_rows` measures those rows, `question_selected_labels` preserves display order, and `draw_question` renders checkboxes, the header, wrapped question, options, custom rows, and description.

## Gotchas
- A successful turn keeps a pending question. `detach_pending_questions` marks it in `follow_up_questions`, so the answer starts a new turn instead of answering the expired request. The marker is keyed by `(thread_id, request_id)`, because two threads can use the same provider request id. Codex receives the tagged `<send_user_message_question_reply>` envelope; other harnesses receive the readable question and answer. A failed or interrupted turn still calls `cancel_pending_questions`, drops the card, and writes one `question.cancel` row with `turnEnded` in the result column. An answered card is already gone, so it records no cancel row. The transcript renders the envelope as the question and answer, never as raw markers, and keeps any text after the closing tag.
- A question from a background thread is answered in that thread. `submit_question_follow_up` reads the question thread's stored permission mode, leaves the active thread's run state alone, and refuses with the card intact while the question thread still owns a turn, queue, rewind, or orchestration. A send that cannot reach the engine restores the card and drops the optimistic transcript row so the answer can be retried.
- A secret answer as a follow-up reaches the provider with its real value, but the stored user message, prompt history, transcript, and rejection queue carry a masked form. `EngineCommand::Submit` has a separate `display_text`; the engine stores and echoes it while the provider prompt keeps the real text.
- A question that arrives in the same read burst as the `turn/start` response is compared with the session thread recorded at `thread/start`, not only the active turn, so the turn's own thread is never mislabeled as a child. `codex_adapter_routes_user_input_questions` sends the question before the turn response and asserts no source.
- Baton produces only `turnEnded`. It has no dismiss key, no provider withdraw event, no pending-card cap, and no restored card after a restart, so those causes do not occur.
- Apply engine lifecycle before provider turn events, and do not clear pending interactions on `TurnStarted`. A provider can emit a question alongside a new turn; clearing at start loses the overlay and cancels the request. `TurnFinished`, `TurnFailed`, and `TurnInterrupted` own request cleanup. `a_turn_start_keeps_a_pending_interaction` covers the start case, and the release approval probe caught the race.
- An ACP agent exit cancels the open question and fails the turn. The terminal event removes only that thread's pending question; another thread's request stays. Proof: `an_acp_agent_exit_fails_the_turn_and_restarts_cleanly` and `a_terminal_event_clears_only_its_thread_pending_interactions`.
- Codex, Claude, Grok, Antigravity, and OpenCode 2 emit this event today.
- An OpenCode form field that depends on another field through `when`, an `external` field, and a hidden field are not offered, because Baton cannot evaluate or fill them. A field with no answerable content makes the whole form cancelled instead of pending, so the turn cannot hang.
- An OpenCode `multiselect` field answers with an array and every other field answers with one string, matching the form's own `Form.Value` union. A `boolean` field has no options in the schema, so the overlay offers Yes and No.
- Claude offers only the labels it sent, so its questions carry no custom row unless the option list is empty. Claude keys its answers by question text, so a prompt id is the question text, trimmed.
- Codex and Claude answers carry the picked option's label and trimmed description separated by an em dash, capped at 1024 UTF-8 bytes (1 KiB). A description that is empty or equal to the label is omitted, and a custom answer stays unchanged. ACP, Grok, Antigravity, and OpenCode keep their own reply formats.
- The overlay shows six options at a time and keeps the selected row in the window. The Other row is always last.
- A child thread id is shortened to eight characters in the header.
- Multi-select submits the checked labels in the order the options appear, not the order they were toggled. An empty selection is not submitted.
- The extension question card keeps one `QuestionDraft` (`{ selected: string[]; custom: string }`) per prompt in `extension/src/workspace/interactionAnswer.ts`: `pickQuestionOption` replaces the pick and clears custom text on single-select and toggles while keeping custom text on multi-select; `editQuestionCustom` clears a single-select pick and keeps multi-select picks; `questionDraftAnswers` trims custom text, ignores whitespace-only text, and orders multi-select picks by the prompt's option list; `questionDraftReady` requires every prompt; `questionAnswerPayload` returns `null` for a partial answer. `scripts/demo_fake_codex.py` answers `multi question` with a `multiSelect: true`, `isOther: true` prompt so the packed e2e drives the real card.
- A secret answer is masked on screen but sent as typed, because the provider asked for the value. A follow-up that carries a secret answer also masks the stored message and prompt history with `***`.
- Held-Enter protection relies on the `REPORT_EVENT_TYPES` kitty keyboard flag Baton pushes; a terminal that sends only presses cannot tell a repeat from a new press. A repeat of Shift+Enter or Alt+Enter still adds a newline in a multiline custom answer, and a repeat in the option list is ignored.
- An Antigravity elicitation `string` field with no `oneOf` is a free-text question and is single-line unless the schema gives a string default. A `number` field or an empty `oneOf` is declined. A single-line pasted answer turns each CRLF, CR, LF, or Unicode line separator into one space.
- An Antigravity elicitation `array` field's `maxItems` becomes `QuestionPrompt.max_selections` only when the field is multi-select and the cap is lower than the option count; `maxItems` 0 declines the form because no answer can pick an option. `QuestionPrompt::accepts` counts listed options only, so a custom answer beside a capped pick set still passes when it names no option, while custom text that names a listed option once the cap is reached is refused. `option_for_answer` matches a non-empty exact option id first, then the `option-N` index, then a label, and an empty value never matches an unassigned empty option id.

## Proof

- `question_answer_carries_a_trimmed_bounded_description`
- `user_input_questions_keep_labels_custom_and_secret`
- `user_input_response_maps_native_ids_and_custom_answers`
- `question_events_do_not_leak_the_responder`
- `question_picker_answers_each_question_in_order`
- `question_picker_accepts_a_custom_answer`
- `question_picker_shift_and_alt_enter_add_newlines_to_a_custom_answer`
- `question_picker_single_line_submits_on_shift_enter_and_folds_breaks`
- `question_picker_single_line_submits_on_alt_enter`
- `a_single_line_question_footer_omits_the_newline_hint`
- `antigravity_elicitation_form_free_text_fields_are_single_line`
- `question_picker_ignores_a_held_enter_on_the_next_question`
- `a_multiline_custom_answer_wraps_inside_the_question_pane`
- `a_long_multiline_custom_answer_keeps_the_cursor_and_footer_visible`
- `question_picker_toggles_multi_select_options_in_display_order`
- `question_picker_caps_a_multi_select_prompt_at_its_max_items`
- `a_capped_multi_select_refuses_custom_text_that_names_another_option`
- `option_for_answer_prefers_an_exact_id_and_ignores_empty_values`
- `a_two_choice_cap_reports_the_plural_limit`
- `a_multi_select_prompt_caps_its_listed_options`
- `antigravity_elicitation_form_reads_max_items_for_a_multi_choice_field`
- `remote_question_take_enforces_the_multi_select_cap`
- `attach_questions_carry_a_multi_select_cap`
- `child_question_overlay_names_the_child_and_lists_options`
- `secret_question_masks_the_custom_answer`
- `a_successful_turn_keeps_its_question_for_a_follow_up`
- `a_failed_turn_still_records_why_its_question_was_cancelled`
- `a_kept_question_answers_as_a_codex_follow_up`
- `a_background_question_answers_in_its_own_thread`
- `the_same_question_id_on_two_threads_keeps_separate_follow_up_markers`
- `a_secret_follow_up_masks_the_store_and_transcript`
- `a_masked_follow_up_reaches_the_harness_but_stores_the_masked_text`
- `an_unreachable_engine_restores_the_follow_up_card`
- `a_follow_up_carries_the_thread_goal`
- `question_answer_display_keeps_option_labels_and_hides_custom_values`
- `question_reply_display_parses_the_envelope`
- `a_question_reply_envelope_renders_as_question_and_answer`
- `codex_adapter_routes_user_input_questions`
- `antigravity_interactions_become_question_prompts`
- `antigravity_question_response_maps_a_unique_label_to_its_option_id`
- `antigravity_question_response_refuses_an_ambiguous_label`
- `antigravity_duplicate_names_get_distinct_labels_and_select_the_right_option`
- `xai_multi_select_response_keeps_every_choice`
- `acp_adapter_routes_antigravity_interactions_to_the_tui_surface`
- `question_probe.py` runs a fake Codex app-server, selects both option descriptions and a custom note through the real TUI, and checks the fake server receives both picked answers with the em dash separator and the custom note unchanged.
- `question_followup_probe.py` lets the fake Codex turn complete under an unanswered question, answers it, and checks the question stays, the old request gets no real answer, the second turn carries the envelope, the transcript hides the markers, and the audit has `question.answer` with no `question.cancel`. A second phase asks a secret question, answers it with a custom token, and checks the provider gets the token while the screen, stored message, and prompt history show `***`.
- `approval_probe.py` runs a fake Antigravity ACP agent, answers an approval request, answers an `interaction_` question, and answers a duplicate-label question by selecting `Same label [opt-two]`. It checks all native responses.
- `question_multiline_probe.py` runs a fake Codex app-server through the real TUI: an empty custom submit stays open, Shift+Enter (`CSI 13;2u`) and Alt+Enter (`CSI 13;3u`) wrap `line one`, `line two`, `line three` inside the question pane, Enter sends the multiline answer unchanged, a held Enter repeat (`CSI 13;1:2u`) on question 2 of a card leaves it unanswered, and the next press answers both questions with the selected options.
- `question_single_line_probe.py` runs a fake Antigravity ACP agent through the real TUI: a plain string field with no default opens a single-line answer, typed and bracketed-pasted breaks fold to spaces on one row, its footer omits the newline hint, a held Shift+Enter repeat does not submit, a Shift+Enter press submits, a string field with a string default keeps Shift+Enter as a newline, and the fake agent receives `q1 == "alpha beta gamma"` and `q2 == "one\ntwo"`.
- `antigravity_elicitation_probe.py` runs a fake Antigravity ACP agent through the real TUI: a single-choice form maps the picked title to its const; a multi-select form with `maxItems: 1` and Alpha, Beta, Gamma shows `space toggle (up to 1), enter submit`, refuses the second pick with `choose at most 1 option` while `[x] Alpha` stays and `[ ] Beta` stays unpicked, and the fake agent receives `q1 == ["a"]` of length one; a third multi-select form with `q1_other` picks Alpha, types custom `Beta` and Enter, is refused with `choose at most 1 option` while `answer: Beta_` stays and nothing is sent, then clears it, types `notes`, and the fake agent receives `q1 == ["a"]` with `q1_other == "notes"`; 25/25 at `antigravity-elicitation-after-custom-1798850914-53001` on `db9236cc`, while the old binary fails the cap and custom cap checks at `antigravity-elicitation-before-custom-1798850188-34269`.
- `extension/tests/interactionAnswer.test.ts` `question answer drafts` block: single pick replaces, multi toggle, single pick clears custom, single custom clears pick, multi custom keeps picks, option display order plus trimmed custom text, custom-only multi-select answer, trimmed single custom answer, whitespace-only is no answer, ready requires every prompt, a multi-select draft caps its listed picks at `max_selections`, custom text that names an offered option counts toward the cap while custom text that names none rides beside it, and a null `max_selections` is uncapped.
- The packed Chrome e2e multi question block (`scripts/demo_fake_codex.py` `multi question`): clicks Alpha and Beta, checks both `aria-pressed="true"` and Submit enabled, toggles Alpha off, re-picks it, types custom text with the picks still pressed, submits, and records `{ q1: ["option-0", "option-1", "also this"] }`.
