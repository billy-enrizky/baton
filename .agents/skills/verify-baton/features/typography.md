# Transcript typography

## Sub-features
- Soft line breaks inside a paragraph are joined and reflowed to the terminal width. A hard break (two trailing spaces) and an indented continuation line keep their own row.
- A fenced code block shows its language in a tinted header rule and paints every code row as a full-width tinted band. A bare fence uses the label `code`.
- Rust, JavaScript, TypeScript, Python, shell, JSON, TOML, YAML, and diff blocks use a small renderer-owned highlighter. Keywords, strings, numbers, comments, function names, type names, and diff additions or removals have distinct colors.
- Inline `*italic*`, `**bold**`, `~~strikethrough~~`, code, and links keep their meaning. Arithmetic asterisks and snake_case words stay literal.
- Task list items render as `☑` or `☐`. Nested bullets use `•`, `◦`, and `▪` markers tinted accent, secondary, and muted by depth. Top-level ordered numbers use secondary, nested ordered numbers use accent, and both `1.` and `1)` delimiters are accepted.
- Blockquote gutters use the secondary color with muted quote text.
- A Markdown link keeps its label and destination unless both strings are equal, in which case it is shown once.
- A link label can contain nested brackets, and its destination can contain nested parentheses. A zero-width non-joiner stays in the label, and sentence punctuation after the closing parenthesis stays plain.
- A user prompt renders with an accent `›` gutter and no filled background block. Continuation rows use a two-space gutter.
- An assistant identity row (`provider model`) appears once per response at the left edge, and the response body is inset two columns. The row repeats only after a user prompt or when the identity changes.
- The stored final assistant message suppresses the identical live stream during the completion handoff, so one reply appears once. The check scans only the last eight history rows, so a long transcript costs a constant amount per frame.
- Tables keep their columns and alignment. Headings lose their `#` markers and distinguish levels by color and weight: level 1 is accent bold underlined, level 2 is secondary bold, level 3 is text bold italic, and level 4 and deeper are muted italic.
- The composer tints a leading slash command in accent, `@` and `$` tokens in secondary, bare http and https links in underlined secondary, and backticked code with a tinted background and muted backtick delimiters.
- A variation-selector emoji pair is compared across frames. When the glyph cell or its trailing cell changes, the viewport is cleared and rendered once more, so an overlay that moved onto or off the trailing cell lands at the new column instead of leaving a stale half-cell. A stable frame keeps one render pass.
- At startup the TUI asks the terminal for its background color with an OSC 11 query and builds every frame for a light or dark background. A light background swaps each dark palette role for a dark-ink, tinted-fill equivalent at the color backend, so text, borders, selections, and diff tints keep their meaning and contrast. A terminal that does not answer within the short budget falls back to the dark palette and never blocks startup. The `theme` row in `/settings` overrides the detected background with `auto`, `light`, or `dark`, stores the choice as `theme` in `config.json`, and swaps the backend palette with a full repaint so caches cannot keep old colors. A focus gain or editor return re-checks the background after 250 ms of input silence; any key, mouse, or paste cancels the recheck, so the probe never reads an active keystroke.

## How to get to it (user POV)
Send any prompt. The reply renders in the transcript with the rules above. The PTY proof uses a fake Claude harness and a fixed Markdown reply.

## Proof
- `tui::markdown::tests::soft_wrapped_paragraphs_reflow_to_the_terminal_width`
- `tui::markdown::tests::fenced_code_names_its_language_and_fills_the_row`
- `tui::markdown::tests::a_long_code_language_label_is_clipped_to_the_width`
- `tui::markdown::tests::headings_render_as_plain_text_without_hashes`
- `tui::markdown::tests::heading_levels_use_distinct_colors_and_weight`
- `tui::markdown::tests::inline_italic_bold_and_strikethrough_carry_their_modifier`
- `tui::markdown::tests::arithmetic_asterisks_and_snake_case_stay_literal`
- `tui::markdown::tests::task_lists_get_checkboxes_and_nested_bullets_use_a_smaller_marker`
- `tui::markdown::tests::nested_bullets_and_ordered_numbers_use_depth_colors`
- `tui::markdown::tests::ordered_lists_accept_parenthesis_delimiters`
- `tui::tests::composer_tints_links_and_backticked_code`
- `tui::markdown::tests::rust_code_uses_distinct_token_colors`
- `tui::markdown::tests::diff_code_tints_added_and_removed_lines`
- `tui::markdown::tests::links_keep_the_label_and_url_unless_they_match`
- `tui::markdown::tests::link_labels_keep_nested_brackets`
- `tui::markdown::tests::link_urls_keep_nested_parentheses`
- `tui::markdown::tests::link_labels_keep_a_zero_width_non_joiner`
- `tui::markdown::tests::link_punctuation_stays_outside_the_destination`
- `tui::markdown::tests::renders_tables_with_alignment_and_removes_markdown_pipes`
- `tui::markdown::tests::impossible_tables_fall_back_to_labeled_records`
- `tui::markdown::tests::table_cells_keep_inline_markup_and_unicode_width`
- `tui::markdown::tests::bidi_copy_keeps_logical_text_and_maps_visual_columns`
- `tui::markdown::tests::a_wrapped_paragraph_keeps_its_rtl_base_direction_on_ltr_rows`
- `tui::markdown::tests::a_wrapped_url_fragment_keeps_its_identity_and_paragraph_direction`
- `tui::markdown::tests::url_mask_tracks_balanced_parentheses_and_trailing_punctuation`
- `tui::markdown::tests::an_arabic_letter_mark_refuses_the_pass`
- `tui::markdown::tests::an_sgr_colored_paragraph_is_reordered_and_keeps_its_color`
- `tui::markdown::tests::table_cell_copy_keeps_logical_order`
- `tui::tests::transcript_selection_maps_bidi_visual_columns_to_logical_text`
- `tui::tests::user_messages_use_a_prompt_gutter_instead_of_a_filled_block`
- `tui::tests::repeated_assistant_identity_renders_once_per_response`
- `tui::tests::a_persisted_final_reply_is_not_rendered_twice`
- `tui::tests::a_persisted_reply_is_not_rendered_twice_after_a_trailing_diff_row`
- `tui::tests::assistant_messages_render_basic_markdown`
- `tui::tests::assistant_body_uses_a_two_column_gutter`
- `tui::tests::a_vs16_pair_change_detects_an_overlay_on_the_trailing_cell`
- `tui::tests::a_vs16_pair_change_forces_one_extra_render_pass`
- `tui::tests::a_vs16_pair_overlay_move_finishes_at_its_new_column`
- PTY: `scripts/vs16_tab_repair_probe.py --binary target/debug/baton`. It renames a tab to a title with two VS16 emoji, opens a second tab, cycles back, and requires the changed tab style to clear the viewport and repaint the title.
- PTY: `scripts/typography_probe.py --binary target/debug/baton`. It requires the `›` prompt gutter, exactly one assistant identity row, the two-column assistant body gutter, the reflowed paragraph once, no raw heading marker, distinct heading-level colors, nested bullet colors, ordered and sub-numbered colors, the task checkbox, table and link colors, code language and token colors, the composer link and inline-code tints, and exactly one stored assistant message.
- Extension: the packed Chrome e2e sends `heading sample` and requires h1 through h6 to descend in computed font size, h1, h2, and h3 to use 650, 620, and 600 weights, h5 and h6 to use distinct muted colors, the nested bullet and ordered lists to cycle disc, circle, square and decimal, lower-alpha, lower-roman, and the three marker colors at each depth to differ.
- PTY: `scripts/table_records_probe.py --binary target/debug/baton`. At 36 columns it renders a six-column table as `Owner: alice` and five more labeled records, keeps the following prose, rejects raw pipes, `| ---`, and the grid separator, and checks exactly one stored assistant message.
- PTY: the transcript probe also renders a wide table with `**alpha**`, `` `1` ``, `浙江`, and a local link. It requires the grid to remain aligned, the bold marker and backticks to disappear, the link label to appear once, and the full-width characters to reach one screen row.
- PTY: `scripts/bidi_transcript_probe.py --binary target/debug/baton`. It sets `BATON_BIDI=1`, seeds Hebrew prose and a balanced-parenthesis URL, checks the visible screen is reordered, copies with F7, and requires the clipboard to hold the logical text with no visual-order text. The fixed binary passes 8/8; the previous main binary fails the visual URL and three clipboard checks.

### Formal
```sh
JAVA_HOME=/opt/homebrew/opt/openjdk@21 PATH=/opt/homebrew/opt/openjdk@21/bin:$PATH \
  TLA2TOOLS_JAR=/path/to/tla2tools.jar \
  bash local_docs/verification/transcript-presentation-state-machine/run.sh
```

`transcript-presentation-state-machine` covers the label fold, the stored-reply handoff, and the live stream. It checks `LabelsExact`, `PersistedHidesLive`, `StoredReplyVisible`, and `FinalRenderedOnce`. The `Label`, `Live`, and `Stored` mutants fail their named invariants.

```sh
bash local_docs/verification/vs16-repair-state-machine/run.sh
```

`vs16-repair-state-machine` covers a changed VS16 pair and a stable frame. It checks `RenderedMatchesCurrent` and `StableOnePass`; the `Never` and `Always` mutants fail their named invariants.

## Gotchas
- Truncation counts whole grapheme clusters. A ZWJ family, a flag, or a combining mark is never cut in half; when the cluster does not fit, it is dropped and the ellipsis stays within the char budget. `grapheme_probe.py` renames a tab to `abcdefghijklmno` plus a family emoji plus `xyz` and proves the tab strip shows `abcdefghijklmno…` with no ZWJ and no replacement glyph; the previous binary emitted a dangling ZWJ.
- A hard break is a line that ends with two spaces. Removing those spaces lets the paragraph reflow.
- A line that starts with indentation is treated as preformatted text and is not joined to the paragraph above it.
- The dedupe compares the live buffer with the stored text exactly. A provider that rewrites the final text after the stored row lands can still show a second copy.
- The typography probe is zero-cost: it uses a fake harness, not a model turn.
- The highlighter is intentionally small and line-based. A multiline string, a nested block comment, or template interpolation can keep the default code color; the block and its width remain correct.
- Bidi is a display transform, not a copy transform. Keep logical text and a visual-to-logical index map with every transcript row; rendered spans are the drawing source, not a safe copy source.
- A wrapped row shares the paragraph's resolved direction; resolving per row flips later rows and breaks URL fragments. Carry URL identity from the full paragraph, keep balanced parentheses, and refuse the pass when an invisible bidi control appears.

The palette does not change typing latency: `palette_typing_probe.py` measures key-to-echo p50 and p95 in a dark and a light session against a 50 ms p95 budget.
The terminal cursor stays hidden but parks on the composer caret after each draw, so an IME candidate window appears at the text instead of at the last painted cell; an open overlay suspends the anchor.
