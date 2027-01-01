# Composer file mentions

## Sub-features
- Typing `@` opens up to eight ranked project files immediately once the index is ready; adding a query offers up to four matching directories first, then files. Directories come from the parents of the indexed files and carry a trailing slash.
- A typed leading `./`, `../`, or `/` is ignored while matching, so `@./src/ma` and `@./My File` offer the same rows as `@src/ma` and `@My File`. A dot only counts as `./` or `../`, so a dotfile such as `.env` keeps its dot, and a space right after the prefix stays prose.
- Tab or Enter replaces only the `@token` with `@<path> ` and keeps the rest of the prompt and the caret position.
- The project index loads once per working directory in a background thread. Ordinary text never starts a load, and the typing path never runs `rg` per keystroke.
- `a@b` is an address, not a mention: a mention must start the token.
- Ignored files are excluded, and the ranking is the same subsequence matcher `/files` uses, with a literal substring match ranked above a subsequence match.
- The same `@` picker also matches composer model mentions by harness and model id words, up to eight rows: `@openrouter kimi`, `@moonshotai kimi`, `@kimi openrouter`, `opencode:moonshotai`, and `kimi-k3` all find a configured `openrouter/moonshotai/kimi-k3` under `opencode`. A query under two non-space characters matches no model, so `@g` never floods the picker, and every query word must start a word of the folded `{provider} {model}` text, with accents folded and non-Latin combining marks kept attached to their letter. Candidates are each harness's static catalog, the thread's configured model, the current model, and the cached live catalog for the thread's profile.
- Accepting a model writes the bare `model:<provider>/<model> ` form with no `@`, matching T3's `formatComposerModelMention`, and Enter on a model row completes it instead of sending the prompt.
- An active mention is anchored at its `@`. A space keeps the picker open while the caret stays at the end of the query, so typing `@openrouter kimi` word by word never closes and reopens the picker between words. A space right after the `@` is prose (`meet @ 5pm`), a newline, tab, or another `@` closes the search, moving the caret off the mention clears the anchor, and accepting a result clears the anchor so the inserted `@docs/My File.md ` does not reopen on its trailing space. Past a space, only a path that literally holds the typed words stays offered, after the same leading prefix strip, because fuzzy path search would match most prose.

## How to get to it (user POV)
Type a prompt and mention a file:

```
explain @src/ma
```

Typing `@src` first offers `src/` with the `project directory` label; accepting it leaves `@src/` with the caret inside the mention, so the next characters narrow the files inside.

The composer shows `src/main.rs` and the other matches. Press Tab or Enter to accept, then finish the sentence. The sent prompt contains `@src/main.rs`.

## Driving it with the PTY harness
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/file_ref_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence/file-mentions
```

The probe creates a git fixture with `src/main.rs`, `src/parser/mod.rs`, `README.md`, and `docs/My File.md`, and a config with the `opencode` default model `openrouter/moonshotai/kimi-k3`. It types `explain @src/ma`, requires the ranked `src/main.rs` row, the `project file` description, and the completion footer, presses Tab, and requires `explain @src/main.rs` with no partial token left behind. It then types `@src`, requires the `src/` and `project directory` rows, presses Tab, and requires `@src/` without a trailing space, types `ma`, requires `src/main.rs`, and completes to `@src/main.rs `. It types `mail a@b` and requires that no mention row and no index-loading hint appear. It types `use @openrouter`, requires the model row and `opencode model`, types a space and requires the model row is still shown, types `kimi` and requires the model row, then presses Tab and requires `use model:opencode/openrouter/moonshotai/kimi-k3 ` with the `@` query gone. It types `meet @ 5pm` and requires no mention row, types `@My File`, requires `docs/My File.md` and `project file`, presses Tab, and requires `@docs/My File.md ` with no reopened picker. It then types `@./My File`, requires `docs/My File.md` and `project file`, presses Tab, and requires `@docs/My File.md ` with no reopened picker; types `@./src/ma`, requires `src/main.rs` and `project file`, presses Tab, and requires `@src/main.rs `; and types `@./ My File` to require that no project file or directory row appears. Finally it types an absolute path outside the project, requires the `absolute file` row, presses Tab, and requires the path inserted unchanged after `@`.

## Unit proof
```sh
cargo test --locked --lib -- file_reference ordinary_text_does_not mention_anchor model_mention a_dot_slash_prefix subsequence_queries_match_in_order
```

`file_reference_token_detects_a_mention_and_ignores_an_address` covers the token boundary, the bare `@`, an address, and a multi-byte path. `file_reference_token_keeps_a_space_separated_mention` proves interior spaces stay part of a mention while a leading or trailing space, newline, or tab ends it. `file_reference_suggestions_replace_only_the_mention` seeds the index and proves Tab edits only the token. `file_reference_enter_completes_instead_of_sending` proves Enter on a mention completes it instead of dispatching the prompt. `file_reference_offers_directories_before_files` proves directory rows come first and Tab inserts the trailing slash. `files::tests::directory_candidates_list_unique_parents_with_trailing_slashes` proves unique parent derivation, ordering, trailing slashes, and the empty-query case. `ordinary_text_does_not_start_a_file_index_load` proves plain text leaves the index untouched and the composer quiet. `a_dot_slash_prefix_in_a_file_mention_matches_the_same_paths` proves `./`, `../`, and `/` strip before matching for spaced and unspaced paths, dotfiles keep their dot, `...` is unchanged, a space right after a prefix suppresses file and directory rows, and a literal path match ranks above a subsequence. `files::tests::subsequence_queries_match_in_order` proves the shared ranking keeps literal substrings above subsequence matches.

The model mention tests live in `models::tests::model_mention_matches_provider_and_model_words`, `model_mention_matches_requires_a_word_start`, and `model_mention_matches_folds_accents_and_keeps_non_latin_marks`, plus `tui::tests::model_mentions_match_provider_and_model_words_past_a_space`, `accepting_a_model_mention_replaces_it_with_a_bare_reference`, `enter_on_a_model_mention_completes_instead_of_sending`, and `model_mentions_include_the_cached_live_catalog`. The continuation tests are `mention_anchor_token_keeps_only_a_valid_continued_query`, `a_space_keeps_an_active_model_mention_open_for_the_next_word`, `accepting_a_spaced_file_mention_does_not_reopen_the_picker`, and `moving_the_caret_off_a_continued_mention_closes_the_picker`. The `composer-mention-state-machine` gate checks the mention lifecycle with six mutants.

## Gotchas
- The inserted path is project-relative on purpose. The provider runs in the thread's working directory, and an absolute path would put the home directory into the transcript, every later handoff, and any egress path.
- The index is capped at `crate::files::MAX_FILES`. A larger repository still ranks the capped set, the same limit `/files` uses.
- Only `./` and `../` count as dot prefixes, so `.env`, `.github`, and `..hidden` keep their dots. A space right after a stripped prefix (`@./ My File`) is prose. The helper in `src/tui/mod.rs` strips repeated `./`, `../`, `/`, and `@` prefixes before calling `ranked_indices` or `directory_candidates`, which themselves still take the stripped query.
- The suggestion cache key includes the caret position, the mention anchor, the index length, and the loading flag, and a completed load clears the cache, so a mention typed before the index arrives refreshes and moving the caret inside a mention recomputes the rows.
- The anchor lives on `TuiState` and is updated after every composer key and paste. `set_input` and `replace_input_range` clear it, so accepting a row or replacing the draft ends the continued search. `file_reference_token` stays stateless; a direct token always opens the picker, and only a trailing-space query depends on the anchor.
- Switching to a thread with a different working directory starts a new load. Events from the previous request are discarded by request id.
- A bare `@` opens the ranked list immediately once the index is ready; a second `@`, newline, or tab ends it, and a space right after `@` stays prose.
- Directories are derived from the indexed files, so an empty directory with no tracked files is not offered. Ignored directories are absent for the same reason as ignored files.
