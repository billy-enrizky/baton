# Slash command choices

## Sub-features
- Typing `/` lists every command in the completion registry, including `/help` and the `/exit` alias.
- `/help all` opens a scrollable overlay with every command and its description; a short terminal scrolls instead of clipping the last commands. Type a command and a space for its syntax.
- Typing a command followed by a space lists valid argument choices, or its argument syntax when the command takes free-form text.
- Partial command and argument text filters the same list.
- Tab completes the selected choice; Enter runs the line when it already names something the handler acts on and completes it otherwise.
- If Up or Down moved the selection, Enter completes the highlighted row before the bare complete command runs. With the completion list untouched, Enter still runs a complete command and opens its picker.
- An exact registered command runs even when the composer has trailing whitespace, so `/auth `, `/model `, `/git review`, and `/git merge` open their submenus instead of completing the first row.
- Every picker paints the cursor on the selected row only. The switch, model, settings, MCP, roles, mode, effort, and retry pickers painted `❯` on every row, so the list looked entirely selected. The composer's argument suggestions now follow the same rule.
- Dynamic pickers window around the selected row instead of always drawing the first eight or ten. With more entries than the window, the hidden rows scroll out of view and only the selected row carries the `❯` cursor, so `/runs`, `/copy`, `/agents`, `/queue`, `/inbox`, and `/checkpoints` stay usable deep in a long list.
- `/auth <provider>` opens a scoped billing picker, `/switch <provider>` opens that harness's profile step, and `/switch <provider> <model>` switches directly. Enter runs them, so a billing or harness query is never rewritten into `/auth <provider> subscription` or `/switch <provider> <model>`.
- `/switch` without arguments walks harness, profile, model, and effort pickers; every row carries the valid choices, a cooling profile is refused in place, and Escape cancels without changing the thread.
- `/login` lists every harness with the command it runs. Enter suspends the TUI, runs the harness login with inherited stdio, then resumes and reports the result. Antigravity answers its ACP Google sign-in, so its row reads `Google sign-in in browser or API key`. A running turn blocks a login instead of sharing the terminal.
- A command with a fixed argument set offers the whole set, not a sample. `/switch`, `/effort`, `/mode`, `/auth`, `/login`, and `/multi` are checked against the constants the handlers read, so a new provider, mode, effort level, or billing mode cannot appear in one place only, and the verbs documented by the `/git`, `/mcp`, `/goal`, and `/orchestrate` usage lines must all be offered by their completions.
- Every command answers after a space with a completion list, an argument syntax hint, or an explicit no-arguments hint. A command with no choices says `enter runs it` instead of claiming a choice will complete.
- The `/auth` picker sizes to the terminal: it shows all twelve rows when there is room and keeps the selected row visible when there is not.
- `/auth` refuses a billing change during a running turn and rejects more than two arguments, so the banner cannot claim a mode the live child is not using and a typo cannot partially apply.
- `/effort <value>` accepts only the six offered levels. Any other token opens the effort picker and sets a notice naming the valid levels, so a typo cannot be stored as a thread effort. On an ACP harness the adapter applies the value to the advertised `thought_level` select, refuses a level outside that list with the offered values, and continues the turn on the current level. `normalize_reasoning_effort` stays lenient for role and harness configuration, which may carry provider-specific values.
- Capability-dependent completions follow the active harness: `/effort` offers its levels on Codex, Claude, Cursor, Grok, and a configured ACP agent, while Antigravity uses a leveled model and OpenCode lists the selected model's variants; `/rewind` offers `--native` only on Codex and OpenCode. The composer hint names the limitation instead of advertising an unusable choice.
- Free-form commands still accept typed text.

## How to get to it (user POV)
Open the TUI and type `/mode `, `/model`, `/switch `, `/effort `, `/auth `, `/mcp `, `/orchestrate `, `/git `, or `/runs `. The `/git` list includes Status, Commit all changes, Commit staged changes, Push current branch, Checks, Open pull request, Review pull request, Merge pull request, and Cancel.

## Driving it with the PTY harness
```sh
.agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe types `/find ` and requires its argument syntax, then types `/mode `, requires all four permission choices and the completion hint, presses Tab to accept `default`, presses Enter, and requires the resulting `permission mode: default` notice. It then types `/model`, requires the model picker header, filter hint, and Enter/Escape affordances, requires a model count of at least two, at least two model options counted by the catalog names they show, exactly one cursor, and closes it with Escape. It opens `/skills` against isolated skill trees with `SKILL.md` files, requires the count, `enter insert`, both source rows, selects the Codex row, requires the insertion notice plus source and orchestrate warnings, and checks the composer line for `$codex-demo `. It opens `/settings`, requires both global rows, the marked options row, the read-only harness row, `enter apply`, and `esc`, writes `single` and the bell on, checks both notices, and verifies the persisted `config.json`. It types `/files ` and requires the `files [--ignored] [query]` argument syntax, types `/files --` and requires the `/files --ignored` completion, then runs `/files --ignored env` and requires the `files --ignored matching "env"` heading, the `.env` row, and the ignored-files warning. It runs `/files pmod rs:12`, requires the `files matching "pmod rs"` heading, the `line 12` target, the `src/parser/mod.rs` row found by two independent subsequence tokens, and the `enter insert`, `ctrl+o open`, and `esc close` affordances, presses Enter, and requires the `inserted src/parser/mod.rs:12` notice. It reopens `/files ` and requires the picked file as the first recent row. It reopens `/files pmod rs:12`, presses Ctrl+O with a fake Code executable, proves `--goto <path>:12` reached the editor, and requires the `opened src/parser/mod.rs:12` notice after the TUI restored. It types `/grep ` and requires the grep usage, types `/grep --` and requires the `--case`, `--case-sensitive`, `--word`, and `--regex` completions, then runs `/grep parse`, requires the `grep "parse"` heading, the `src/parser/mod.rs:1` row, and the `ctrl+o open`, `enter insert`, and `esc close` affordances, presses Enter, and requires the `inserted src/parser/mod.rs:1` notice. It reopens `/grep parse`, presses Ctrl+O with the fake Code executable, proves `--goto <path>:1` reached the editor, and requires the `opened src/parser/mod.rs:1` notice after the TUI restored. It types `/pin ` on a fresh home and requires the composer line `pin [<id>]` plus the `move` choice, which is the only window where a user learns the argument forms before any thread exists; that leg is its own probe, `pin_usage_hint_probe.py`, so it can run without the store setup the picker legs need.

It opens `/pin`, toggles a pinned row, closes that picker, creates and pins a second thread, then runs a real `/pin move <second-id> down`. It requires the moved notice, refreshed picker, and swapped row order, closes the picker, runs the same move again, requires the last-position boundary notice, reopens the picker, sends Ctrl+Down, requires the moved notice and refreshed row order while the picker stays open, and requires a clean `/quit`.

The probe filters `/auth antigravity ` and requires both billing choices. It opens `/auth`, requires the `1/12` position, the key row, the missing-key row, the `antigravity api` row that a tall terminal now shows without scrolling, and the apply hint, wraps to `12/12`, opens `codex api`, requires the API source picker and proves it wrote no mode, runs `/auth codex`, requires the scoped `Billing: codex` picker with the current mode marked and proves the query did not rewrite `config.json`, then selects `grok api` without a key, and requires the source picker with the direct XAI row before Escape.

It opens `/login`, requires all six harness rows, their commands, the Antigravity explanation, the `enter run` hint, and one cursor, then selects Codex. A fake `codex` earlier on `PATH` records its argv, so the raw transcript must contain `fake-codex-login login` and the restored screen must show `codex login finished`. No real harness login runs.

The probe also sends `/auth ` and `/model ` with the trailing space left by Tab completion. Each must open its picker and leave the line empty, which covers the path where Enter used to replace the command with its first argument.

The probe opens `/git`, selects Checks against a fake `gh`, requires the PR header and pass/pending rows, then creates and pushes `feat/pr`, runs `/git pr`, requires the confirmation with `example/repo`, `feat/pr -> origin/main`, the generated title and body row, presses Enter, and requires the `opened pull request #43` notice with the fake URL. The fake `gh` rejects a pull request lookup or creation that omits the repository binding.

The probe executes `/git checks` and `/git status` directly from the composer, requiring each overlay and its close hint. The single-cursor `/auth` invariant is covered by the TUI unit test; the PTY proof covers the 12-row window, key readiness, missing-key refusal, and persistence.

The full sweep runs every command in one isolated session and requires each
command's stable surface, no panic or unknown-command text, and a clean `/exit`.
Before running each command it types the command and a space and requires a
completion list, an argument hint, or the no-arguments hint, so a command that
offers nothing after a space fails the sweep:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/slash_sweep.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

`/quit` is covered by the slash probe.

Both the probe and the sweep record the absolute binary path, its SHA-256, `baton --version`, and the repository source commit in `summary.json`, so an installed-binary claim identifies the exact artifact that ran.

The retry probe owns `/retry ` completion because it needs failed turns. It
requires `/retry 1` and `/retry 10` with their failed-turn descriptions, then
types the exact `/retry 1` form to prove it wins over the longer completion
prefix, opens the picker, and completes the retry through the fake harness.

Installed-binary proof: the slash probe and the 50-command sweep passed against the v0.4.3 Homebrew binary. The v0.4.3 release predates `/login`, `/plan`, `!`, Ctrl+K, `/btw`, `/merge-back`, `/questions`, and the newer usage picker, so the installed-binary claim stops at that release. Re-record both probes against the first release that contains the newer commands, and compare `baton --version` before judging a command missing. The summaries live under the gitignored `local_docs/verification/evidence/` directories.

## Gotchas
- `/model` merges the live list with the static known catalog, so a short or degraded live probe still shows every known model.
- The displayed permission banner uses the provider default when the explicit value is `default`. The command notice reports the selected value; the banner reports the effective provider mode.
- `/open` choices come from the current store. A temporary home has no threads, so it may show no choices until a thread is created.
- Turn-number choices for `/review`, `/commands`, and `/fork --turn` come from the current thread history.
- `/mcp remove`, `/runs`, and `/copy` choices come from the MCP registry, current store, and conversation.
- `/pin move ` offers both directions only for pinned threads in the current project. The probe enters the full ID from the picker row because the move notice, refreshed order, and boundary result are part of the proof.
- `/git` completes status, commit, commit --staged, push, checks, pr, review, and merge. The unit tests execute both the picker Checks row and exact `/git checks`. The probe commits the isolated repository, checks the real git subject and exact file list, pushes to a local bare remote, checks its head, opens Checks against a fake `gh`, and requires the PR header and the pass/pending rows. It then pushes `feat/pr`; `/git pr` requires the repository, base, title, body, and HEAD preview, and Enter requires the created PR notice and URL.
- The sweep forbids `unknown /git action`, so the nested-command regression that produced it cannot pass unnoticed.
- Enter used to replace any line that was a strict prefix of a completion, which turned the `/auth codex` query into `/auth codex subscription` and changed billing mode on the next Enter. `is_complete_command` now marks `/auth <provider>` and `/switch <provider>` as complete, the unit tests assert that Enter clears the input and opens the scoped picker, and `config.json` stays unchanged.
- The same prefix rule also swallowed the trailing space from Tab completion for bare picker commands. `is_complete_command` now treats every exact `SLASH_COMMANDS` entry as complete, plus `/git review` and `/git merge`, so the picker opens on the first Enter.
- A command whose usage string was missing showed nothing after a space. This note used to claim that `command_usage` covered every entry and named a test that did not exist; `/pin` was in fact the one command with no usage line, so a bare `/pin` read as `enter runs it` with no syntax. `every_slash_command_states_its_arguments_in_the_composer_hint` now walks the registry and fails with the list of commands that have no usage line or no composer hint, and `/pin` gained `pin [<id>] | pin move <id> up or down` after the specific `move` arm.
- `trailing_space_opens_the_bare_auth_picker` and `picker_commands_are_complete_without_an_argument` cover the exact-command path.
- `every_remaining_picker_paints_one_cursor` renders each of those eight pickers and requires exactly one `❯`, which fails when any of them reverts to the always-on cursor.
- The sweep only required some hint after a space, so a completion offering one of five choices passed. `every_fixed_choice_completion_offers_the_whole_accepted_set` and `nested_git_completions_offer_every_documented_action` now compare the offered set to the handler's own source, and narrowing `/mode` to two literals makes the first fail with `completion omits acceptEdits`.
- The probe counted `❯` rows as option rows, so a picker that painted a cursor on every row satisfied "at least two model options". It now counts the catalog model names it can see and separately requires one cursor; run against the binary before the cursor fix, it reports `model picker must paint one cursor`.
- The dynamic pickers drew `❯` on every row and stopped at eight or ten entries, so a selection past the cap had no visible cursor and no visible row. `picker_window` now centers the window on the selection and clamps it to the list end, and `dynamic_pickers_window_around_the_selection_and_show_one_cursor` asserts each picker hides the first row, shows the selected row, and paints exactly one cursor.
