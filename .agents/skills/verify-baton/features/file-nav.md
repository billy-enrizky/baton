# File navigation

## Problem

A terminal user has to recall a path or shell-expand one to reference a project file, and a plain path still leaves the user to scroll to a symbol or compiler location. Some useful files are gitignored, such as local environment templates, generated sources, and vendored configuration, so they need an explicit path without making every ignored file visible by default. Users revisit the same few files, so a per-directory recent list promotes the last pick within its match tier. Baton needs one small file-navigation surface that works from the shell and from the TUI without embedding an editor.

## Goals

- Find a project file from a terminal query without pasting an absolute path.
- Let a user opt into the gitignored inventory in the TUI with a visible warning.
- Carry a selected line target from `/files` or `/grep` into the composer as `path:line`, and map the same target to editor-specific argv for Ctrl+O and `baton open`.
- Launch the selected `/files` target or `/grep` match in `VISUAL` or `EDITOR` without leaving the TUI workflow.
- Keep discovery, containment, recency, and editor launch local and dependency-light.
- Read a project file in a bounded, read-only snapshot without leaving the TUI or opening a second thread.

## Non-goals

- An embedded editor or a second editor protocol.
- Changing `VISUAL` precedence or adding a configurable launch key.
- A TUI that silently includes gitignored files, secrets, or build output.
- Replacing the TUI `/open` thread picker.

## Proposed architecture

`src/files.rs` owns discovery, ranking, line-target parsing, editor parsing, and the editor argv mapping. `src/cli.rs` exposes `Open { path, print }`; `src/main.rs` parses `path[:line]`, resolves containment, records the recent file, and builds the launch command. `src/tui/mod.rs` reuses the shared parser for `/files` and inserts `path:line`; `/grep` produces `path:line` targets from content matches. Ctrl+O in either picker calls `launch_picker_editor`, which prepares the same `EditorCommand` before closing the picker, stores it as a pending launch, and the run loop suspends the terminal, runs the editor, restores raw mode and the alternate screen, forces a full redraw, and reports the result. `src/store.rs` stores recency. Tests in `src/files.rs` and `tests/files_cli.rs` cover the mappings and the real binary path.

## Sub-features

### Discovery and ranking

- `baton files [query...]` lists files below the current `-C` directory with paths relative to it.
- Ripgrep is preferred. `baton files` falls back to `git ls-files` when `rg` is unavailable inside a repository. An empty directory returns an empty list on both backends.
- Hidden project files such as `.github`, `.vscode`, `.idea`, `.husky`, and `.env.example` remain discoverable. Tool caches and build output are pruned: `.git`, `node_modules`, `.next`, `.venv`, package-manager stores, `.local/share`, and the `target` directory directly under `-C`. From the repository root, `src/target` stays discoverable.
- Every query token must match either as a substring or as an in-order subsequence. Ranking tiers are: exact filename, exact path or path-end match at a `/` boundary, filename prefix, every token as a substring in the filename, every token as a substring in the path with at least one token ending at a segment boundary, every token as a substring in the path, every token as a subsequence of the filename, then every token as a subsequence of the path. Tokens are independent and order-free, so `pmod`, `pmod rs`, and `rs pmod` all find `src/parser/mod.rs`; subsequences may cross path separators and are case-insensitive. Substring tiers always beat subsequence tiers. Matched characters are highlighted in the picker, including when the picker opens from `/files <query>`, and shorter paths win inside the two subsequence tiers when recency is equal. An exact path end outranks a longer filename prefix, so `config/default.ini` and `default.ini` both rank `zzz/config/default.ini` above `aaa/config/default.ini.example`.
- Query tokens filter during discovery, so unmatched files do not consume the match cap, but the tree walk and ripgrep output capture are unchanged. The merged match list is capped at 20,001 across both discovery passes before ranking.
- Tracked and untracked nonignored files are listed by default. `--ignored` adds gitignored files to the same ranked pool in the CLI and `/files`. The CLI needs a high enough `--limit` to show a short `.env`; the picker uses its own 20,001 inventory cap.
- `--json` returns `schema_version`, an absolute `cwd`, `query`, `ignored`, `limit`, `truncated`, `capped`, `count`, and `files`. `capped` means a match was dropped at the 20,001 cap; `truncated` also covers the global `--limit`. A broken pipe on JSON output exits cleanly.

### Recent paths

- Recently selected paths are stored per canonical project directory, up to 200; worktrees do not share them. The CLI uses its canonical `-C` root and the TUI uses the thread's canonical project directory.
- Recency breaks ranking ties before length and path order and never beats a better match tier. `/files` or `/grep` Enter, Ctrl+O in either picker, and `baton open` record a selection. `baton files` and the `/files` picker read the list; `/grep` records selections but ranks its results by path and line. `baton files` prunes dead project directories.

### Editors

- `baton open <path[:line]>` resolves only files inside the current `-C` directory, prefers `VISUAL` over `EDITOR`, splits quoted editor commands including empty quoted arguments, preserves Windows path separators and Unix backslashes, and waits for the editor process.
- A trailing 1-based location suffix (`src/app.py:12`, `main.go:12:5`, `src/app.py:12:`, `main.go:12:5:`, `src/app.ts(3,5)`, `src/app.py#L12`, `src/app.py#L10C5-L20C2`, `src/app.py:12-20`, `src/app.py:12:5-18:10`, with an ASCII hyphen or an en dash (U+2013) in every range) is parsed with the same rules as `/files`; a range opens at its first line and the column is dropped. When the literal path exists, `baton open` opens it instead of splitting a suffix out of its name. Code-family editors (`code`, `code-insiders`, `codium`, `cursor`, `windsurf`) receive `--goto path:line`. `vim`, `vi`, `view`, `gvim`, `mvim`, `nvim`, `emacs`, `emacsclient`, and `nano` receive `+line path`. Helix, Sublime, Zed, and unknown editors receive `path:line`.
- `--print` prints the quoted launch command without starting the editor. It still requires `VISUAL` or `EDITOR` so the argv form is known. Quoting targets the host shell: POSIX single quotes on Unix and best-effort double quotes on Windows.

### `/files` picker

- `/files [--ignored] [query] [:<line>]` opens a TUI picker over the capped inventory for the current thread's project directory. Discovery runs on a background thread behind a loading panel, so the TUI keeps drawing. Esc closes the picker while loading; the background scan is not cancelled and its result is discarded.
- `--ignored` is opt-in. An ignored picker shows `files --ignored` in the heading and a warning that build output and secrets such as `.env` can appear. The mode heading and warning remain visible while the scan is loading. The flag is removed from the query and line-target text.
- A leading `-` after `/files`, including `/files --`, completes `--ignored`, and the completion description names the secret and build-output risk. Bare `/files ` shows the usage hint but no flag suggestion, so Enter executes the command instead of completing a flag.
- Unknown `--` flags are rejected with the `/files [--ignored] [query] [:<line>]` usage instead of being treated as query text.
- Enter inserts the selected path or `path:line`, adds a trailing space, shows `inserted path[:line]`, and closes the picker. A compiler location pasted as `path:line:`, `path:line:column`, or `path:line:column:` filters and inserts as `path:line`; `path(3,5)`, `path#L12` (with optional column or range), `path:12-20`, and `path:12:5-18:10`, with an ASCII hyphen or an en dash in the range, filter on the path and insert as `path:firstLine`. A listed filename that ends in one of those shapes, such as `notes#L12`, stays whole and inserts without a line; a tool-location query such as `foo(3,5)` also prefers a listed file holding the mark (`foo(3,5).md`) over splitting path `foo` line 3. Typing narrows the loaded rows, Backspace edits the filter, Esc clears the filter and then closes, and Up/Down/PageUp/PageDown scroll.
- A load that finishes after the picker closes or is replaced is ignored.
- An initial load with no files closes the picker and reports `files: no files here | caches and build output are pruned`, or `files: no matches for "<query>"` when a query was supplied, with an optional ` (line N)` suffix from the line target. The prefix is `files --ignored:`, and the no-query body says `cache directories are still pruned` in ignored mode. A discovery error closes it with `files: <error>`. A live filter that leaves no rows keeps the picker open with `no files match`, or `no matches in the loaded inventory` when the inventory was truncated and no search is running. A truncated-inventory footer shows `inventory capped at 20,001 | type to search the full tree` while the filter is empty and `inventory capped at 20,001 | full-tree matches searched automatically` while filtering.
- A capped inventory (20,001 rows) whose live filter has no exact filename or path-end match starts a 120 ms debounced background `list_files` search over the full tree with the current filter, preserving `--ignored`. While it runs, the count reads `searching`, the empty row reads `searching the full tree for exact matches`, and the footer says the full tree is being searched. Returned matches are appended without duplicates and the 20,001 cap is kept by dropping non-matching rows first. Results whose picker request, live filter, search flag, or generation token went stale are ignored; closing, launching, previewing, or inserting cancels the search. Enter pressed while only the search can find a match reports `files: searching the full tree` instead of `files: no matches`.
- Enter while the scan is loading has no row to act on and does nothing. The loading panel shows only the Esc affordance.

### `/preview` snapshot

- `/preview <path>[:line]` (also accepting `path:line:`, `path:line:column`, `path:line:column:`, `path(line,col)`, `path#L12` with optional column or range, `path:12-20`, and `path:12:5-18:10`, with an ASCII hyphen or an en dash in the range) opens a full-screen read-only snapshot of a project file. Bare `/preview` opens the same file picker as `/files`, and Ctrl+P in `/files` previews the selected row. A trailing location marks the requested line in the numbered gutter, and a literal file whose name holds the suffix (`notes#L12`) is preferred over splitting the suffix off.
- The path resolves inside the thread's project root through the shared file-containment rule. A missing file, a directory, a path outside the root, binary content with a NUL byte, or an unsupported decode is refused with a sanitized notice and leaves the current view in place.
- The snapshot reads at most 2 MiB and 5,000 lines. UTF-8, UTF-8 with a BOM, and UTF-16LE or UTF-16BE with a BOM decode through the shared text reader. A byte cap that lands inside a multibyte sequence drops at most four trailing bytes before giving up. Tabs expand to four spaces and terminal controls are stripped.
- The header names the relative path, the current visible range, and the scroll keys; it adds `truncated; o opens the full file` when the byte or line cap was reached. The numbered gutter marks the requested line with the accent color.
- Code files are syntax-highlighted by extension for Rust, JavaScript, TypeScript, Python, shell, JSON, TOML, YAML, and diff. The preview keeps the token colors but not the code-block background, so the gutter and the line stay one visual row.
- Up and Down scroll one line, PageUp and PageDown scroll fifteen, Home jumps to the start, End jumps to the maximum, and the mouse wheel scrolls three. The maximum is set from the last drawn content height, so the first key before a draw cannot scroll past the content.
- `o` opens the real file at the current line through the shared editor launcher. `r` reloads the same path at the current scroll line; a failed reload keeps the existing snapshot and reports the error. Esc closes the preview. A thread switch, including `load_thread_state` and `open_thread_by_id`, clears it.
- A preview never writes a message, starts a turn, or creates a thread. The `/files` Ctrl+P path records the recent file, but a direct `/preview` does not.
- Tests: the nine `tui::file_preview::tests` cases cover relative paths, a target line, outside-root refusal, binary refusal, byte and line truncation, UTF-16, a multibyte cut, an empty file, and a literal file holding a location suffix. `tui::tests::preview_command_opens_a_read_only_snapshot`, `bare_preview_opens_the_file_picker`, `files_picker_ctrl_p_opens_the_selected_preview`, `file_preview_scrolls_and_closes`, and `file_preview_closes_when_the_thread_changes` cover the TUI path.
- PTY: `.agents/skills/verify-baton/scripts/file_preview_probe.py` drives `/preview README.md`, PageDown, End, Esc, and `/files` Ctrl+P in the real TUI. It checks the header, path, line numbers, scrolling to line 16 and line 80, the return to chat, the picker entry, and unchanged thread and message counts.
- Formal: `local_docs/verification/file-preview-state-machine` checks `ClosedHasNoContent`, `ScrollWithinContent`, `ReloadKeepsPath`, `NoSwitchLeak`, and `NoReopenAfterClose`, with `IgnoreScrollClamp`, `ReloadOtherPath`, `KeepPreviewOnSwitch`, and `ReopenAfterClose` mutants.

### Ctrl+O editor launch

- Ctrl+O in `/files` or `/grep` prepares and launches the selected target in `VISUAL` or `EDITOR`. The loaded heading names `ctrl+o open`, `enter insert`, and the Esc behavior; the field order differs between pickers. The loading panel keeps `ctrl+o open` and `enter insert` hidden but still shows Esc, and Ctrl+O pressed while loading reports a wait notice.
- `/files` passes its command or live-filter line target. `/grep` passes the selected match line. Both use the same editor-specific argv mapping as `baton open`.
- The target is resolved and the editor executable is preflighted before the picker closes. A loading scan, no matching row, no editor, an unclosed quote, an executable not on `PATH`, a missing file, or a path outside the thread project directory leaves the picker open with a sanitized notice.
- A prepared launch records the recent file, closes the picker, shows the transient `opening path[:line]` notice, suspends the TUI, runs the editor in the thread directory, restores the terminal, and reports `opened path[:line]` or the editor error.
- The TUI is blocked while the editor runs, so queued turn events and approvals render only after it exits. Enter insertion remains unchanged.

### `/grep` picker

- `baton grep <query> [--case-sensitive] [--word] [--regex] [--json]` searches file contents with ripgrep and a `git grep` fallback. Hidden project files such as `.github` are searched, VCS and cache directories are pruned, binary files are skipped, and matches are sorted by path and line before the global `--limit` caps them.
- JSON returns `schema_version`, `cwd`, `query`, the flags, `limit`, `truncated`, `count`, and `matches` with `path`, `line`, and a 300-character `text` preview. The query is trimmed, multiple words form one phrase, and no matches exits 0.
- `/grep [--case|--case-sensitive] [--word] [--regex] <query>` opens a TUI picker over the same search. Discovery runs on a background thread behind a loading panel, typing narrows the loaded matches by path, line, or text, Backspace edits the filter, Enter inserts `path:line `, shows `inserted path:line`, and closes the picker, Ctrl+O launches the selected match at its line, Esc clears the filter and then closes, and Up/Down/PageUp/PageDown scroll.
- A leading `-` after `/grep`, including `/grep --`, completes `--case`, `--case-sensitive`, `--word`, and `--regex`. Bare `/grep ` shows usage without a flag suggestion, so Enter executes the command rather than completing a flag.
- `/grep` has no ignored-file mode. Unknown `--` flags, including `--ignored`, are rejected with the `/grep [--case|--case-sensitive] [--word] [--regex] <query>` usage.
- The picker caps at 200 matches. When the cap is hit, the footer says to close the picker before running `/grep` again. An empty filtered result shows `0 loaded` in a truncated heading and `no matches in the loaded results` in the body rather than claiming the project has no match. Esc during loading closes the picker, and a search that finishes after the picker closed or was replaced is ignored. Enter while the search is loading has no row to act on and does nothing.
- `base_query`, the live filter, match rows, inserted targets, launch labels, launch errors, picker headings, unknown-flag notices, and zero-result or discovery-error close notices are sanitized before they reach the terminal.

### Line targets

- A trailing location suffix after a non-empty path on the `/files` command or live filter is a line target, not part of the filter: `path:line`, `path:line:column`, `path(line,col)`, `path#L12` (also `#L10-L20`, `#L10C5`, `#L10C5-L20C2`), `path:12-20`, and `path:12:5-18:10`, with an ASCII hyphen or an en dash (U+2013) in every range, plus one trailing colon (`path:line:`, `path:line:column:`, `path#L12:`, `path(3,5):`, `path:12-20:`). A range opens at its first line and the column is dropped. A bare `:12` is filter text. `/files pmod rs:12` loads the multi-token matches, shows `line 12` in the heading, and inserts `src/parser/mod.rs:12 ` when Enter is pressed.
- Line numbers are 1-based positive integers that must fit `u64`. Spaces around a plain `:line` colon are ignored; `:0` and `:00` stay part of the query; leading zeros are normalized (`:007` becomes `:7`). A zero column keeps the line (`mod.py:1:0` opens line 1, matching pylint's 0-based column), and `path(1,0)` does the same. A drive-like one-letter `C:12`, `C:12:5`, or `C:12-20` and a path ending in `:` stay filter text. A literal colon suffix is written with a backslash, so `app\:12` filters `app:12` with no target and `app\:12-30` stays literal. An integer above `u64::MAX` is filter text, not a line target.
- A listed file whose own name holds a location suffix is opened literally: `/files notes#L12` selects `notes#L12` with no line, `/files foo(3,5)` selects a listed `foo(3,5).md` instead of splitting path `foo` line 3, and the picker's live filter, capped search merge, heading highlight, preview, and Ctrl+O launch use the same preference. `/preview notes#L12` and `baton open notes#L12 --print` also prefer the literal file when it exists.
- `/grep` produces a match line for Ctrl+O, but its query is a content search and does not parse a line-target suffix.

## How to get to it (user POV)

```sh
baton -C <project> files parser
baton -C <project> files pmod rs --json
baton -C <project> files parser md --ignored --json
VISUAL='code --wait' baton -C <project> open src/main.rs
VISUAL='code --wait' baton -C <project> open src/main.rs:42 --print
VISUAL='code --wait' baton -C <project> open src/main.rs --print
```

```text
/files pmod rs:12
Ctrl+O launches the selected path at line 12.
/files --ignored env
# Ignored rows show a warning; .env is visible only in this mode.
/grep parse
Ctrl+O launches the selected match at its reported line.
```

## Driving it with the verification harness

### Shared parser and editor mapping

```sh
cargo test --locked --lib files::tests::split_line_targets_are_shared_by_the_cli_and_picker -- --exact
cargo test --locked --lib files::tests::tool_location_shapes_split_like_quick_open -- --exact
cargo test --locked --lib files::tests::listed_files_keep_location_shaped_names -- --exact
cargo test --locked --lib files::tests::open_commands_apply_editor_specific_line_syntax -- --exact
cargo test --locked --lib files::tests::ignored_substring_can_take_a_cap_slot_from_a_primary_fuzzy_match -- --exact
cargo test --locked --lib tui::tests::line_targets_split_from_the_query -- --exact
cargo test --locked --lib tui::tests::files_picker_parses_tool_location_shapes_typed_in_the_filter -- --exact
cargo test --locked --lib tui::tests::files_picker_prefers_a_listed_file_with_a_location_shaped_name -- --exact
cargo test --locked --lib tui::tests::files_picker_tool_location_prefers_a_listed_file_holding_the_mark -- --exact
cargo test --locked --lib tui::tests::files_picker_command_with_a_listed_location_name_clears_the_line -- --exact
cargo test --locked --lib tui::tests::files_picker_search_result_can_turn_a_location_into_a_listed_file -- --exact
cargo test --locked --lib tui::file_preview::tests::a_listed_file_holding_a_location_suffix_opens_literally -- --exact
cargo test --locked --test files_cli open_print_prefers_a_listed_file_and_parses_tool_locations -- --exact
```

### Files CLI

```sh
cargo test --locked --test files_cli files_json_reports_paths_limit_query_and_ignored -- --exact
cargo test --locked --test files_cli files_scope_to_the_current_directory -- --exact
cargo test --locked --test files_cli files_fall_back_to_git_when_ripgrep_is_missing -- --exact
cargo test --locked --test files_cli files_match_subsequence_tokens -- --exact
cargo test --locked --test files_cli ignored_files_reach_the_default_limit -- --exact
cargo test --locked --test files_cli empty_pruned_and_ignored_only_projects_list_cleanly -- --exact
cargo test --locked --test files_cli file_listings_survive_a_closed_pipe -- --exact
cargo test --locked --test files_cli open_print_uses_the_editor_and_rejects_escape_paths -- --exact
cargo test --locked --test files_cli open_print_passes_line_targets_to_common_editors -- --exact
cargo test --locked --test files_cli open_runs_a_known_editor_with_the_line_argument -- --exact
cargo test --locked --test files_cli open_prefers_visual_over_editor_in_a_real_process -- --exact
cargo test --locked --test files_cli open_runs_the_editor_and_propagates_failure -- --exact
cargo test --locked --test files_cli json_cwd_renders_a_non_utf8_directory_lossily -- --exact  # Linux only
cargo test --locked --lib cli::tests::files_accepts_query_ignored_and_json -- --exact
cargo test --locked --lib cli::tests::open_accepts_path_and_print -- --exact
```

### Files picker and launch

```sh
cargo test --locked --lib tui::tests::files_picker -- --nocapture
cargo test --locked --lib tui::tests::files_picker_ctrl_o_prepares_editor_launch -- --exact
cargo test --locked --lib tui::tests::files_picker_ctrl_o_keeps_the_picker_when_setup_fails -- --exact
cargo test --locked --lib tui::tests::files_picker_ctrl_o_uses_a_typed_line_target -- --exact
cargo test --locked --lib tui::tests::files_picker_ctrl_o_waits_for_the_scan -- --exact
cargo test --locked --lib tui::tests::files_picker_inserts_a_line_target -- --exact
cargo test --locked --lib tui::tests::files_picker_loads_ignored_files_with_a_warning -- --exact
cargo test --locked --lib tui::tests::files_picker_reports_empty_and_missing_directories -- --exact
cargo test --locked --lib tui::tests::files_picker_sanitizes_paths_insertion_and_launch_notices -- --exact
cargo test --locked --lib tui::tests::file_row_marks_matches_and_keeps_the_gutter -- --exact
cargo test --locked --lib tui::tests::slash_arguments_expose_choices_and_filter_by_prefix -- --exact
```

### Grep picker and launch

```sh
cargo test --locked --lib grep:: -- --nocapture
cargo test --locked --test grep_cli -- --nocapture
cargo test --locked --lib tui::tests::grep_picker -- --nocapture
cargo test --locked --lib tui::tests::grep_picker_ctrl_o_prepares_editor_launch -- --exact
cargo test --locked --lib tui::tests::grep_picker_ctrl_o_keeps_the_picker_when_setup_fails -- --exact
cargo test --locked --lib tui::tests::grep_picker_ctrl_o_waits_for_the_search -- --exact
```

### Recent files

```sh
cargo test --locked --lib store::tests::recent_files -- --nocapture
cargo test --locked --lib store::tests::missing_recent_projects_are_pruned -- --exact
```

### PTY probe

```sh
.agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
uv run --no-project python .agents/skills/verify-baton/scripts/quick_open_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The PTY `files_line_target_probe.py` drives `/files` and `/preview` through `path:line:`, `path:line:column:`, `path#L12:`, `path:12-20`, `path:12:5-18:10`, the en dash forms of `/files src/app.py:12-20`, `/files src/app.py#L12-L20`, `/preview src/app.py:12-20`, and `/preview src/app.py:12:5-18:10`, `path(3,5)`, a listed `notes#L12` whose cleared query keeps only the literal file, an escaped listed `notes\:12#L3`, a listed `foo(3,5).md`, `/preview reload:12` followed by `r` reload, and the matching preview lines; it passes 85/85 at `files-line-target-1798809186-88726` on binary `e5c10d1e9` and the pre-change main binary at `7ad31c29e` failed 23 checks at `files-line-target-1798544708-43157`. The PTY `quick_open_probe.py` pins ripgrep to `--sort path` through a `PATH` shim so the 20,001-file cap is deterministic, then drives the real TUI: it proves an exact path end outranks a longer filename prefix in a small picker and inserts the exact path, then builds 20,001 fillers, proves the capped heading and count, types a path and then a filename that exist only past the cap, and proves the automatic full-tree search selects, ranks, and inserts the exact path. Evidence: 14/14 at `quick-open-1798337556-9105` (startup 314.3 ms, capped path search 1229.4 ms, capped filename search 1028.1 ms); the same probe against the pre-change `2c1d30f5` binary fails the exact ranking and past-cap checks at `quick-open-1798337583-9911`. The `files-picker-search-state-machine` gate covers the overlay transitions.

### Coverage map

`files::tests` covers ranking, deduplication, the shared match cap, query-first filtering, path containment, editor parsing, Unix backslashes, cache pruning, substring-over-subsequence ranking, multi-token highlighting, the lowercase-length guard, and exact path-suffix and path-end ranking (`exact_path_suffix_and_path_end_outrank_longer_names`). `ignored_substring_can_take_a_cap_slot_from_a_primary_fuzzy_match` proves the ignored pool can displace a primary fuzzy row at the shared cap. `tests/files_cli.rs` builds real git repositories and drives the built binary. It asserts every JSON field, ignored opt-in, default-limit reachability, empty and pruned-only directories, `VISUAL` precedence with both editor variables set, `-C` scope, the `git ls-files` fallback with a `PATH` that has git but no ripgrep, the editor run path including a nonzero exit and a missing editor, a closed stdout pipe for plain and JSON output, and a lossy JSON `cwd` for a non-UTF-8 directory on Linux.

`store::tests::recent_files_upsert_and_order`, `recent_files_are_project_scoped`, `recent_files_are_capped`, `recent_files_survive_reopen`, and `missing_recent_projects_are_pruned` cover the recent-file table. `files::tests::recent_paths_break_ties_without_beating_match_quality` covers the tie-break, `files_picker_prefers_a_recent_file_and_records_the_pick` covers picker recording and ordering, `grep_picker_ctrl_o_prepares_editor_launch` proves the grep launch records the path and line, and `open_records_a_recent_file_for_files_ranking` proves the CLI path.

`tui::tests::files_picker` covers insertion, line-target insertion, filter reset, scrolling, loading, cancelled and superseded loads, cap warnings, empty projects, and missing directories. `files_picker_parses_tool_location_shapes_typed_in_the_filter` proves the parenthesized, hash, and range shapes in the live filter, `files_picker_prefers_a_listed_file_with_a_location_shaped_name` and `files_picker_tool_location_prefers_a_listed_file_holding_the_mark` prove listed-name preference, `files_picker_command_with_a_listed_location_name_clears_the_line` proves a command query naming a listed file drops its line, and `files_picker_search_result_can_turn_a_location_into_a_listed_file` proves the capped search merge re-evaluates the preference. `files_picker_loads_ignored_files_with_a_warning` proves a normal `/files` query cannot see `.env`, `/files --ignored` can, the ignored heading and warning are visible, the normal empty result closes with the expected notice, an ignored empty result closes with the mode marker, an unknown flag with control bytes is rejected without leaking them into the notice, and an ignored no-match close sanitizes its query echo. `files_picker_keeps_the_cap_warning_while_filtering` proves the capped footer names the automatic search while filtering and shows the search row while a search is in flight. `files_picker_search_needs_a_capped_inventory_and_a_missing_exact_match`, `files_picker_capped_search_merges_and_ignores_stale_results`, and `files_picker_search_merge_keeps_the_inventory_cap` cover the debounced rescan gate, stale-result rejection, merge ordering, and cap retention. `files_picker_reports_empty_and_missing_directories` covers the initial empty and discovery-error close paths. `slash_arguments_expose_choices_and_filter_by_prefix` proves bare `/files ` and `/grep ` do not show flag suggestions while a leading `-` exposes the documented flags, including the `--case-sensitive` alias. `grep_picker_parses_search_flags` proves a control-byte unknown flag is sanitized. `files_picker_ctrl_o_prepares_editor_launch`, `files_picker_ctrl_o_keeps_the_picker_when_setup_fails`, `files_picker_ctrl_o_uses_a_typed_line_target`, and `files_picker_ctrl_o_waits_for_the_scan` cover the shared launch lifecycle. `files_picker_sanitizes_paths_insertion_and_launch_notices` proves escape and bell bytes never reach the picker, composer, success label, heading query or filter, or launch notice.

`grep::tests` covers line matches across files, case, word, and regex flags, the sorted cap, hidden-file search with cache pruning, the `git grep` multi-match parser, binary and gitignored exclusion, empty queries, and missing matches. `grep_falls_back_to_git_when_ripgrep_is_missing` proves the fallback through the built binary. `tests/grep_cli.rs` proves the JSON contract, plain output, the flags, no-match success, the empty-query error, and the closed pipe through the built binary. `tui::tests::grep_picker` covers insertion, flags, narrowing, filter reset, loading, a superseded load, usage, no matches, prepared launch, setup failure, and waiting for the search. `grep_picker_sanitizes_match_text_and_insertion` proves escape and bell bytes never reach the match rows, heading query or filter, composer, or inserted target.

The PTY `slash_probe.py` checks the `/files` and `/grep` headings and affordances, `/files --` and `/grep --` flag completions, `/files --ignored env` with a real `.env` row and warning, recent-file ordering, Enter insertion, and a real fake Code launch from each picker. It proves `--goto <path>:12` for `/files`, `--goto <path>:1` for `/grep`, the `opened` notices after terminal restore, and that a failing editor still returns to a usable `/status` screen.

## Alternatives

- Ripgrep with a `git ls-files` fallback was chosen over ripgrep-only. The fallback keeps file discovery usable in a normal clone without another dependency; reopen if its ignore semantics diverge from ripgrep in a way that changes user choices.
- Discovery is scoped to `-C`, not the repository root, because that matches `rg`, `git ls-files`, and the shell's current directory. Reopen if users expect `baton -C src` to search the enclosing worktree.
- Gitignored files join one ranked pool with an explicit `--ignored` flag. Keeping them out by default avoids surfacing secrets and build output, while one pool keeps ignored rows reachable at the default limit; reopen if everyday work needs ignored files without the flag.
- The picker uses a background load plus a client-side token filter instead of synchronous discovery or a tree walk per keystroke, and adds one 120 ms debounced full-tree rescan only when the capped inventory has no exact match. A synchronous scan blocks key handling for the whole scan; reopen for a small project if the loading state becomes more annoying than that block. Reopen the rescan if an uncapped inventory or a local-only ranking makes the extra scan unnecessary.
- Enter inserts and Ctrl+O launches in `/files` or `/grep`. One hidden Enter action would be faster but unpredictable, while a separate mode adds its own escape and selection state. Reopen if users consistently want Enter to open and insertion becomes secondary.
- Query tokens match independently as substring or in-order subsequence instead of using a fuzzy-scoring library, a joint alignment, or glob syntax. This keeps ranking explainable and dependency-free; reopen if real queries miss files users expect.
- Line targets use the inline `:<line>` form with a backslash escape instead of a second prompt. One field keeps the picker interaction small; reopen if users need multiple targets or a symbol chooser.
- Ctrl+O waits for the editor in place instead of a second terminal, detached process, tmux window, or embedded viewer. This avoids a placement and lifecycle model. A hung editor must be killed from another terminal; reopen if attach exists.
- In-TUI Ctrl+O is available in both pickers instead of insert-only plus a shell `baton open`, and instead of limiting launch to `/files`. A `/grep` user often goes from a match directly to the code, and making that path explicit in both pickers avoids retyping the target outside the TUI. The accepted cost is the suspend/restore lifecycle, a blocked event loop while the editor runs, and the preflight and hung-editor handling documented above; reopen if attach or a second-pane editor makes that cost unnecessary.
- TUI ignored files use an explicit `--ignored` flag instead of including ignored paths by default. A terminal picker that silently includes `.env` would be a security and attention trap, so Baton reuses the CLI opt-in, one shared cap, and a persistent warning. Reopen if the warning and flag prove unnecessary for everyday work.
- The editor mapping is deliberately small and explicit: Code-family editors use `--goto`, Vim-family, Emacs-family, and nano use `+line`, and Helix, Sublime, Zed, and unknown editors receive `path:line`. A configurable placeholder was rejected for this slice because it adds configuration and hides the fallback; reopen if a common editor needs another form.

The reasons and reversal conditions for the broader file-navigation decisions live in the [parity ledger](../../../parity.md). This document keeps the slice-specific choices and proof.

## Risks and mitigations

- A line target can be stale or beyond the file length. The parser accepts only a positive integer that fits `u64`; the editor owns clamping. An overflowing suffix stays filter text. `baton open` reports the exact argv in `--print`, and no semantic-symbol claim is made.
- An unknown editor may not understand `path:line`. Known common editors use their native form, and `baton open --print` shows the exact argv. The TUI has no argv preview, so an unknown editor receives `path:line` without that check.
- A missing editor must fail clearly. `baton open` and TUI Ctrl+O refuse an unset variable, an unclosed quote, and an executable that is not on `PATH`. A configured editor that passes preflight but fails to start closes the picker and reports the post-close error after the terminal is restored; that time-of-check-to-time-of-use branch is reasoned from the run-loop error path, not separately tested.
- Windows wrappers may be named `.exe`, `.cmd`, or `.bat`. The program basename is lowercased and all three suffixes are stripped before mapping.
- A path can escape `-C`. `resolve_project_file` canonicalizes and rejects any target outside the root.
- The TUI event loop is blocked while an editor runs. The engine and turn event channels are unbounded, and Baton holds approvals in memory until answered, so queued work renders after the editor exits. A provider-side cancel or disconnect can still invalidate a pending approval, and a hung editor must be killed from another terminal. The in-place wait is accepted because the alternative placement models are larger and the user chose the editor.
- Project file names and user query/filter/flag text can contain terminal control bytes. Picker rows, headings, inserted targets, unknown-flag notices, zero-result and discovery-error close notices, launch labels, and launch errors are sanitized before rendering. The resolved canonical target reaches the filesystem and editor argv; the raw picker path is used for the sanitized label and recent-file record. That is the intended trust boundary.
- Ignored mode can expose build output and local secrets. It is never implicit, the heading names the mode, and the picker shows a warning. The user still chooses whether to insert or open the selected path.
- A capped inventory can trigger one debounced full-tree search per changed filter; the 120 ms debounce and generation token drop superseded scans, and a closed picker ignores the eventual result without cancelling the scan. The 20,001 inventory and 200 grep caps bound retained rows, not peak memory. Ripgrep path output and grep matches are collected before the cap, so a huge repository can use memory proportional to raw output. A closed or replaced picker ignores its eventual result but does not cancel the scan; this is an accepted risk for the local discovery slice because no raw-output bound is enforced yet. The heading or footer reports truncation, and 200 recent paths per project are retained.
- Enabling `--ignored` merges both discovery pools before the shared cap. A substring match from the ignored pool can take a slot ahead of a primary fuzzy match; the cap is a shared match cap, not ignored-only overflow.
- Recency is only a tie-break, so a recent weak match never outranks a better match. A store failure is ignored because recency is a ranking hint.

## Gotchas

- `baton files` uses the global `--limit` for output. A cap hit prints "results truncated at the 20,001-match cap; refine the query"; a limit hit prints "raise --limit".
- `--ignored` makes gitignored files eligible, so build outputs and secrets such as `.env` can appear in terminal output. It is opt-in for that reason.
- CLI discovery and `baton open` are scoped to the current `-C` directory, not the repository root. Running `baton -C repo/src open ../README.md` is rejected. The TUI picker uses the open thread's project directory, which can differ from the process `-C` after `/open`.
- The TUI `/open` still selects threads. `/files` owns project paths, Enter inserts a path or `path:line`, and Ctrl+O launches it with the same editor mapping as `baton open`; `/grep` uses the same launch path with its match line. Unknown editors receive `path:line`.
- A `:line` given on the `/files` command stays for that picker, even after the live filter clears; rerun `/files` without a suffix to drop it.
- The picker loads nonignored files by default. Add `--ignored` to include gitignored paths and expect build output and secrets such as `.env` in the rows.
- `baton open` does not embed an editor. GUI editors should use a wait flag such as `code --wait` if the terminal should block until the file closes.
- Backslash escaping applies only before a quote or whitespace, so Windows paths and UNC prefixes survive parsing. A backslash before a closing quote is still ambiguous on Windows. `--print` quoting is best effort on Windows; the run path uses argv.
- Non-UTF-8 file names are skipped, because the plain and JSON contracts are UTF-8.
- Content search respects ignore rules differently by backend: inside a git repository, both respect `.gitignore`. Outside a git repository only ripgrep can run, and it still reads `.ignore` and `.rgignore`; the `git grep` fallback requires a repository and reads neither. Both search hidden project files and prune VCS and cache paths. Matches are sorted by path and line before capping; the CLI cap is the global `--limit`, the TUI cap is 200, and the footer says when it truncated. Regex syntax is the backend's syntax. Esc does not kill an in-flight search.
- Each discovery pass walks the tree once and keeps at most 20,001 matches; `--ignored` runs the primary and ignored passes and merges them under one 20,001 cap. Substring matches are admitted before subsequence-only matches, so fuzzy decoys cannot evict an exact or name match, but a query with more than 20,001 substring matches still hits the cap.
- Query tokens are independent and order-free inside the subsequence tiers. Token order changes neither matching nor highlight positions; the union is sorted and deduplicated. A token that misses both substring and subsequence rejects the path. Typing narrows the loaded rows, and when the capped inventory has no exact filename or path-end match the picker automatically rescans the full tree with the current filter (preserving `--ignored`), so a path dropped at the cap is found without a rerun. The picker shows the cap footer while the inventory is truncated.
