---
name: verify-baton
description: "Drive baton's Rust CLI, TUI, and MCP stdio and HTTP server through isolated state and prove user-visible behavior. Use after changing slash commands, adapter lifecycle/status, doctor, fork, queue, review, rewind, steering, paste, greeting, approval choices, provider questions, subagent rows, git review or merge, auto-review, MCP tools, turn phases, or any TUI rendering. Also use when a provider readiness or process-leak claim needs live evidence."
---

# Verify baton

Baton is a terminal app, so the proof is a terminal transcript, not a unit test alone. This skill builds the debug binary once, starts each drive in its own PTY with a temporary `BATON_HOME` and working directory, captures a full screen after forcing a redraw, and preserves the evidence. It also runs the slash sweep, the hermetic MCP probe, and the installed-binary check after a release. `scripts/selftest.py` checks every referenced script compiles and proves the PTY oracle can fail.

## Launch

From the repository root:

```sh
cargo build
```

Use `target/debug/baton` for verification. Do not reinstall `~/.cargo/bin/baton` just to test a change.

Every drive gets isolated state:

```sh
BATON_HOME=$(mktemp -d)
WORKDIR=$(mktemp -d)
```

The TUI is usable when the composer prompt (`Ask anything...`) is visible. A short CLI command (`baton doctor --json`, `baton fork --json`, `baton ps --json`) is usable when it exits 0 and prints its JSON object.

## Doctor

Run this first when a drive looks wrong:

```sh
target/debug/baton doctor --json
```

It reports the effective provider binaries, models, auth modes, config files, database state, and tracked process health. In a temporary home the thread count may be zero; that is a valid isolated instance.

## Drive

The helper is `scripts/tui_probe.py`. It opens a PTY, sets the terminal size, waits for the composer, sends one slash command, forces a full redraw, dumps the parsed screen, then sends `/quit` and verifies a clean exit.

```sh
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command /status \
  --expect "adapters:" \
  --expect "codex=" \
  --evidence-dir local_docs/verification/evidence
```

For a CLI proof, use the real binary directly and keep the JSON:

```sh
tmp=$(mktemp -d)
BATON_HOME="$tmp" target/debug/baton doctor --json > /tmp/baton-doctor.json
jq -e '.schema_version == 1 and (.providers | length == 6)' /tmp/baton-doctor.json
BATON_HOME="$tmp" target/debug/baton ps --json | jq -e '.processes == []'
```

The helper writes a timestamped folder under `--evidence-dir` with:

- `screen.txt`: parsed visible screen after the forced redraw
- `transcript.raw`: raw PTY bytes
- `summary.json`: command, expectations, exit code, and pass/fail

## Evidence standards

- Exercise the user path: type the slash command a user types, or run the CLI a user runs. Do not call internal test helpers.
- Capture the result and the side effect. For `/status`, assert the adapter lifecycle line. For `doctor`, assert the schema and provider list. For `ps`, assert the process list.
- A screen assertion must run after a forced redraw. Ratatui sends differential updates, so grepping one keypress frame is not a screen.
- Preserve evidence when cleanup runs. Cleanup removes the temporary home/workdir, never the evidence folder.
- Never kill by process name. The helper kills the exact child PID it started.

## Cleanup

The helper waits for `/quit` and reaps its child. If it times out, it sends SIGTERM then SIGKILL to that exact PID. Remove only the temporary directories the drive created:

```sh
python3 - "$BATON_HOME" "$WORKDIR" <<'PY'
import shutil
import sys

for path in sys.argv[1:]:
    shutil.rmtree(path)
PY
```

Do not remove `local_docs/verification/evidence/`.

## Helpers

Everything under `scripts/` is executable and takes `--binary` plus
`--evidence-dir`, so any of them can be run on the debug build or on an
installed release. `tui_probe.py` is the shared PTY harness: the probes import
it rather than run it, and it owns the screen model, `set_size`, `reap`, and
`binary_identity`, which stamps each summary with the binary digest and both
commits.

Run them from the repository root, the same way the journeys below do:

```sh
# One feature probe against the build, then against an installed release.
uv run python .agents/skills/verify-baton/scripts/settings_theme_probe.py \
  --binary target/debug/baton
uv run python .agents/skills/verify-baton/scripts/settings_theme_probe.py \
  --binary "$(command -v baton)"

# The whole slash surface, with a fresh store per command.
uv run python .agents/skills/verify-baton/scripts/slash_sweep.py \
  --binary "$(command -v baton)" --fresh
```

`slash_sweep.py` and `slash_probe.py` are the two entry points a command
change must pass. Everything else is one feature: pick the probe whose name
matches the file in `features/`. A probe that exits non-zero prints its
failing check and leaves the rendered screen under the evidence directory it
names, so a failure is diagnosable without a rerun.

## Journeys

Use the focused probe for the workflow you changed. Each one prints one JSON summary and exits non-zero on a failed step.

| Journey | Script | Cost |
|---|---|---|
| Transcript file links (`/links`) | `scripts/links_probe.py` | zero, fake Codex app server; a turn prints spaced-folder, GNU ls escaped, git binary, remote target, email-sentence, curly-quote, route-folder, R traceback, Erlang stack-frame, plain Windows, Git stat/numstat/mode/brace-rename, Markdown, cksum-decoy, pip and Git prefix diagnostics, Node stack punctuation, spaced filename ranges, en dash Markdown and colon ranges, fractional timestamp shapes, and bare extensionless filenames with unknown-name decoys; the forty-two picker rows, scroll to row 42, query filter, and stub editor `+line` argv are required |
| Transcript file-link completion | `scripts/links_completion_probe.py` | zero, fake Codex app server; a turn prints two links, `/links ` offers both paths with their context, a typed prefix narrows to one, Tab fills the path, and Enter opens the picker filtered to it (`1/1`) |
| Baton installation shadow check | `scripts/doctor_installation_probe.py` | zero, temp PATH and a symlink to the binary |
| Review overlay, line note, unsent storage | `scripts/review_probe.py` | one small Codex turn |
| TUI native rewind (`/rewind --native`) | `scripts/rewind_probe.py` | zero, uses the OpenCode 401 fixture |
| OpenCode stream text split across network chunks | `scripts/opencode_unicode_stream_probe.py` | zero, fake OpenCode server; a Unicode delta is split mid-character across two writes, and the settled transcript must show the text with no replacement glyph |
| OpenCode file tool result summaries | `scripts/opencode_edit_summary_probe.py` | zero, fake OpenCode server; an edit result must show `src/a.rs +3 -2`, a `write` result must map provider `exists` false and true to `created` and `updated`, a provider `filediff` must supply its patch and counts, a patchless `edit` with `oldString` must show `updated`, an empty `oldString` must stay plain, a failed edit must keep its path without an update label, the unknown-edit check must reject created, updated, and deleted labels, an unrelated top-level metadata object must not mask provider metadata, and `/review` must show both patches and files |
| OpenCode shell tool output tail | `scripts/opencode_shell_output_probe.py` | zero, fake OpenCode server; the completed tool part carries two output lines and the row must show `echo SHELL_TAIL \| 2 lines \| SHELL_TAIL` |
| OpenCode usage-limit reset | `scripts/opencode_usage_limit_probe.py` | zero, fake OpenCode v2 server; a prompt 429 body with `resets_at` must render `usage limit resets ... (in ...)` on the failed turn |
| Antigravity command override | `scripts/antigravity_command_override_probe.py` | zero, fake wrapper off PATH; `commandOverrides.antigravity` must launch the wrapper with its leading arg and answer the turn |
| Antigravity forwarded child tool calls | `scripts/antigravity_child_tool_probe.py` | zero, fake agy acp; a child tool call with a `<uuid>:<call id>` id must not render on the root while a root tool still does |
| Antigravity full-disk exit | `scripts/antigravity_disk_full_probe.py` | zero, fake agy acp writes a disk-full line to the passed `--log-file` then exits 2; the failed turn must name the full disk and free space, not a generic close |
| Antigravity silent turn retry | `scripts/antigravity_turn_retry_probe.py` | zero, fake agy acp writes `machine_generate.go` retry lines to the passed `--log-file` while the turn runs; the TUI must show `server error; retrying` with the attempt and delay, then `rate limited; retrying` with its attempt and delay, and clear the line when the reply lands |
| Codex command override | `scripts/codex_command_override_probe.py` | zero, fake app-server off PATH; `commandOverrides.codex` must launch the wrapper with its leading arg and answer the turn |
| Native Codex profile binding | `scripts/codex_profile_probe.py` | zero, fake app-server on PATH; `/profile codex litellm-ergo` must pass `-c model_provider="litellm"` and `-c model="gpt-6.4"` plus the internal marker env before `app-server`, `thread/start` and `turn/start` carry the profile model, `baton resume --print` prints the flags without running `apiKeyCommand`, switching back to default gives a bare `app-server` argv with no markers, and the `orchestrate --plan-only` coordinator child receives the same flags |
| Claude command override | `scripts/claude_command_override_probe.py` | zero, fake stream-json wrapper off PATH; `commandOverrides.claude` must launch the wrapper with its leading arg and answer the turn |
| OpenCode command override | `scripts/opencode_command_override_probe.py` | zero, fake server wrapper off PATH; `commandOverrides.opencode` must launch the wrapper with its leading arg before `serve` |
| Cursor and Grok command override | `scripts/acp_command_override_probe.py --harness cursor|grok` | zero, fake ACP wrapper off PATH; `commandOverrides.cursor` or `.grok` must launch the wrapper with its leading arg and answer the turn |
| Retry a failed turn (`/retry`) | `scripts/retry_probe.py` | zero, uses a fake Claude harness |
| Pin a role to an empty thread (`/role`) | `scripts/role_pin_probe.py` | zero, uses a fake Codex app server |
| Subscription sign-in from `/auth` or `/login` and the bare pickers | `scripts/auth_login_probe.py` (surfaces `auth`, `login`, `picker-auth`, `picker-login`, `picker-api`) | zero, uses a fake harness binary |
| Harness sign-out from `/logout` or `baton logout` | `scripts/logout_probe.py` (surfaces `logout`, `picker-logout`, `cli-logout`) | zero, fake harness binaries and isolated Antigravity tokens |
| Harness sign-out during a running turn (`/logout` confirmation) | `scripts/logout_confirm_probe.py` | zero, fake Codex app server; No is highlighted by default, typed `y` does not bypass it, No keeps the turn live, and Yes interrupts the turn before the logout command runs |
| Session deletion during a running turn (`/delete` confirmation) | `scripts/delete_confirm_probe.py` | zero, fake Codex app server in single mode; `/delete ` completion rows name `this` and both project thread id prefixes, the running dialog highlights No and a typed `y` cannot bypass it, No leaves the turn live, Yes sends one `turn/interrupt` and holds the row until the interrupted `turn/completed` settles before deleting rows and writing the `thread.delete` audit row, an idle thread deletes by id prefix, and a fresh draft refuses bare `/delete` |
| Remote exec over SSH | `scripts/ssh_exec_probe.py` | zero, starts a temporary local sshd and a fake remote Baton |
| Remote worktree commands | `scripts/ssh_exec_probe.py` | zero, forwards list, create, and clean to the remote Baton |
| Managed worktree report (`/worktrees`) | `scripts/worktrees_report_probe.py` | zero, seeds one managed folder and drives the real TUI |
| Native Codex compaction (`/compact`) | `scripts/compact_probe.py` | zero, fake Codex app server; one short turn, the picker, `thread/compact/start`, and the context-compaction turn lifecycle |
| Native Claude compaction (`/compact`) | `scripts/compact_claude_probe.py` | zero, fake Claude CLI; one short turn, the picker, a resumed session receiving `/compact`, and the compact boundary |
| Queued slash commands during a running turn (`/plan`, `/review`, `/init`) | `scripts/queued_slash_probe.py` | zero, fake Codex app server in single mode; `/plan` and `/init` typed while turn 1 streams show the queue notice and act only after turn 1 is released (plan overlay opens, `CLAUDE.md` is created, Escape closes the overlay), then `/review` typed during gated turn 2 opens the review overlay on turn 2's diff only after release, then `/init` queued during gated turn 3 and left deferred on a background thread after `/new` and release never runs after an idle `/logout codex` completes and Shift+Tab returns to that tab |
| Disabled commands during a pending submit or running turn (`/import`, `/sessions`, `/resume`, `/worktree`, `/worktrees`, `/move`, `/task`, `/memory`) | `scripts/during_task_matrix_probe.py` | zero, fake Codex app server and fake `gh`; the gated pending submit rejects `/import` and `/memory`, the gated running turn rejects all eight listed commands (including the `/memory --settings` variant, the `/task 7` form, and `/import extra`) with the wait notice and no overlay, `gh` call, memory picker, or worktree, then after release `/sessions` opens, `/task bogus` still validates, and `/memory` opens the memory picker |
| Pending-submit input hold (`/new`, `/fork`, chord, palette) | `scripts/fork_pending_input_probe.py` | zero, fake Codex app server and a blocking `apiKeyCommand`; the turn's key lookup holds `submit_pending` before `TurnStarted`, `/new` and `/fork` each show the hold notice and stay in the composer with no thread switch and no fork row, Ctrl+N and a palette `/sessions` are refused with the wait notice without changing the thread, composer, or overlay, then the released turn starts, Enter on the held `/fork` dispatches it (receiving `/fork`'s open-turn refusal), a fresh `/new` opens a draft immediately, and the source turn completes in the background |
| Pending trusted setup retry | `scripts/pending_setup_probe.py` | zero, fake Codex app server; fails setup once, proves the pending marker, retries before the turn, clears the marker, and completes the turn |
| Managed worktree clean (`/worktrees` then `c`) | `scripts/worktrees_clean_probe.py` | zero, creates a real task folder and removes it in the real TUI |
| Managed worktree clean with an initialized submodule (`/worktrees` then `c`) | `scripts/worktree_cleanup_tui_probe.py --submodule` | zero, fake Codex app server, real orchestration worktree, and the real TUI |
| Worktree removal hidden-work guards | `scripts/worktree_cleanup_tui_probe.py --removal-guards` | zero, real worktree, CLI, and TUI; a same-size edit hidden by `core.checkStat=minimal` and `core.trustctime=false`, an `assume-unchanged` edit, and a `skip-worktree` edit are listed dirty and kept by `worktrees --clean`, a teardown that sets `status.showUntrackedFiles=no` and creates a file is kept with `git worktree remove failed`, and the TUI removes the worktree after the file is gone |
| Worktree removal hidden tracked edit in a submodule | `scripts/worktree_cleanup_tui_probe.py --submodule-hidden-tracked` | zero, real worktree, CLI, and TUI; an `assume-unchanged` edit in `deps/sub` is invisible to both statuses, unforced cleanup keeps the worktree with `worktree cleanup refused: submodule deps/sub has tracked edits hidden from git status`, teardown does not run, and the TUI removes the worktree after the flag is cleared |
| Worktree detached commit preservation | `scripts/worktree_cleanup_tui_probe.py --detached-commit` | zero, real worktree, CLI, and TUI; a detached commit no ref holds is listed `detached | clean`, unforced TUI cleanup parks it on the free `detached-<slug>-<sha7>-2` branch when the base name is taken, keeps the pre-existing branch at the seed, removes the worktree, and shows `preserved detached commit ... on branch ...` |
| Paused worktree, submodule, and task-folder cleanup guard | `scripts/worktree_cleanup_tui_probe.py --paused`, `--submodule-paused`, `--task-submodule-paused` | zero, real worktree or task folder and TUI; forced CLI and TUI cleanup keep a paused rebase or cherry-pick in a managed worktree, submodule, or task folder, teardown does not run, and a second clean after resolving removes it |
| Post-teardown paused cleanup guard | `scripts/worktree_cleanup_tui_probe.py --teardown-paused` | zero, real worktree and TUI; the teardown starts a bisect, forced CLI and TUI cleanup recheck after teardown and keep the worktree, the fixture resets so the TUI hook creates the paused state again, and a retry removes it after the bisect resets |
| Stale-status forced cleanup guard | `scripts/worktree_cleanup_tui_probe.py --stale-error-paused` | zero, real worktree and CLI; a corrupt index makes `worktrees --json` report an entry error while a paused rebase remains, `worktrees --clean --force` keeps it without running teardown, and restoring the index and aborting the rebase lets cleanup remove it |
| Missing project folder cleanup guard | `scripts/worktree_cleanup_tui_probe.py --missing-project` | zero, real worktree and CLI; `worktrees --clean --force` keeps a worktree after its project folder moves, then removes it after the folder is restored |
| Managed worktree switch (`/worktrees` then `s`) | `scripts/worktrees_switch_probe.py` | zero, creates a real task folder and switches an empty thread into it |
| Schedule prompt preview (`/schedule`) | `scripts/schedule_preview_probe.py` | zero, creates a thread through the CLI, drives the real TUI add form, and checks the selected row shows the full prompt under the scheduled-task label |
| Steer acknowledgement and a stop after it landed | `scripts/steer_ack_probe.py` | zero, fake Codex app server; a delayed steer acknowledgement must show the waiting row, clear it on delivery, name the delivery, and Esc asks for a follow-up |
| Remote TUI over SSH | `scripts/ssh_chat_probe.py` | zero, local sshd and the real TUI on both ends |
| Configured agent add | `scripts/provider_add_probe.py` | zero, fake ACP server and two TUI starts |
| Interactive API credential recipes | `scripts/auth_api_probe.py` | zero, drives the real picker and checks `config.json` |
| Per-harness usage guidance in `/limits` | `scripts/limits_guidance_probe.py` | zero, fake Grok binary and an isolated home |
| Thread move and session clear | `scripts/move_probe.py` | zero, seeded store and the real TUI |
| Missing workspace recovery | `scripts/workspace_recovery_probe.py` | zero, fake Codex app server and the real TUI; a deleted folder pauses Enter with the prompt kept and no turn recorded, the restored folder sends the kept prompt, `/move` recovers, `/projects` marks the missing root, and `baton projects` text and JSON carry the missing flag |
| Managed policy locked settings | `scripts/policy_settings_probe.py` | zero, drives `/settings` and `/status` under a policy |
| Old tool-call retention | `scripts/tool_call_retention_probe.py` | zero, real TUI and seeded 1.2 GB store; `/settings` row, warning, config, audit, locked policy, idle and delegated pruning, fresh/side/live-turn/queued-task/delegated-fresh protection, stale turn settlement, stamp, 1 GiB gate, and page reclaim |
| Managed remote policy feed | `scripts/policy_remote_probe.py` | zero, local HTTP server and an Ed25519 test key; `baton policy sign`, draft `baton policy check`, installed `baton policy show`, wrong key, wrong audience, redirect, HTML answer, saved-copy fallback, poisoned cache refusal, optional pointer, the TUI cap notice, and the TUI refusal without a usable copy are required |
| Managed auto-memory policy and Claude turn environment | `scripts/memory_policy_probe.py`, `scripts/memory_policy_turn_probe.py` | zero, drives `/memory` and a fake Claude turn |
| Claude `@` imports in `/memory` | `scripts/memory_import_probe.py` | zero, drives `/memory` with a project `CLAUDE.md` that imports `AGENTS.md` and an external `../outside.md`, and checks the external marker |
| External memory import approval | `scripts/memory_import_approval_probe.py` | zero, drives `/memory` with an external `../outside.md`, selects the row, sees the approval screen, declines, reopens `/memory`, and proves the question does not repeat; a user-scope `@rules/style.md` import is selected afterward and must open with no approval screen |
| Subagent memory folders | `scripts/subagent_memory_probe.py` | zero, drives `/memory` with an agent definition that declares `memory: user`, selects the Subagent memory row, and checks the folder is created |
| Memory settings files | `scripts/memory_settings_probe.py` | zero, drives `/memory` with an existing user settings file, selects the User settings row, and checks the editor receives that exact path |
| Memory settings completion | `scripts/memory_completion_probe.py` | zero, isolated home, Claude config, and repo; `/memory ` offers `/memory --settings`, Tab completes it, and Enter opens the picker with the first Memory settings row selected (memory-completion-1798718398-75363); installed 0.4.417 fails at memory-completion-1798718427-76557 |
| Vim composer mode | `scripts/vim_normal_probe.py` | zero, isolated home and repo with `{"vimMode": true, "keymap": {"toggle_vim_mode": "ctrl+x"}}`; the composer starts ` NORMAL `, swallowed typing inserts nothing, `i` enters ` INSERT ` and Esc returns to normal keeping the draft, `0~`/`3l~`/`x`/`u`/`2~` edit the draft, Esc in normal clears it, `/status` runs from normal and returns ` INSERT `, Ctrl+X toggles the mode and its notice, and the `/settings` `vim composer mode` row writes `vimMode: false` (vim-normal-1798722656-30453); installed 0.4.420 fails at startup at vim-normal-1798721395-57965 |
| Codex project memory fallbacks | `scripts/codex_project_memory_probe.py` | zero, temp `CLAUDE_CONFIG_DIR` and `CODEX_HOME`; a trusted project `.codex/config.toml` replaces the user fallback list |
| MCP keychain secrets | `scripts/mcp_secret_probe.py` | zero, fake keychain command and temp `HOME`, `CURSOR_HOME`, `GROK_HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `XDG_CONFIG_HOME`; the TUI sets and removes a secret, then `/mcp sync` expands it into Claude, Codex, Cursor, Grok, and OpenCode configs |
| ACP Registry bearer auth | `scripts/registry_auth_probe.py` | zero, local HTTP server; a configured token is sent and an unauthenticated request gets 401 |
| Repo turn hooks | `scripts/turn_hooks_probe.py` | zero, fake Codex app server and a real git repo; trusted before/after hooks run around exec, and a failed before hook refuses the turn before the provider starts |
| Switch flow | `scripts/switch_profile_probe.py` | zero, profile-aware fake Codex app server; `/switch` walks harness, profile, profile-scoped live models, and model-scoped efforts, refuses a cooling profile, commits provider/profile/model/effort atomically, and proves Left/Esc and `/model` do not leak the flow |
| Codex hook warning text | `scripts/codex_hook_warning_probe.py` | zero, fake Codex app server; `/switch codex` and a turn receive a `hook/completed` warning, the TUI shows its readable text, and no raw ANSI escape is rendered |
| Live thought preview | `scripts/reasoning_preview_probe.py` | zero, fake Codex app server; two streamed sentences with a pause between them, and the live thought must show only the first |
| Stored reasoning rows | `scripts/reasoning_row_probe.py` | zero, fake Codex app server with held stages; a pre-tool thought streams under `live.reasoning` with an empty `live.text`, clears from the live row when the tool start persists it, a post-tool thought stays live beside streaming `live.text`, then the turn settles into `user`, `reasoning`, `tool`, `reasoning`, `assistant` rows in order |
| Tool call groups | `extension/tests/e2e/extension.e2e.ts` (`tool sample` block) | zero, packed Chrome extension and fake Codex app server; three command rows must collapse to one group row with a failed badge, open to three collapsed calls, open each call's wrapped detail box with its status word, and toggle on Ctrl+T and Alt+Shift+T |
| Browser tab management | `extension/tests/e2e/extension.e2e.ts` (tab management block) and `tests/e2e/tab-management.headful.ts` | zero, packed Chrome extension plus a headful run of the installed extension directory at `chrome-extension://agkhhihjjmlipdanapcnbkcfmoofphoe/workspace.html`; create, switch, change URL, rename with and without the origin grant, close, and close a selection must each write an undo path, closing must wait for the preview, and every undo must restore the tab |
| Composer tab mention | `extension/tests/e2e/extension.e2e.ts` (tab mention block) | zero, packed Chrome extension; `@tab:` on a fresh thread must list the fixture tab with its origin, insert `@tab:<id> `, send one turn with a tab chip and no raw untrusted block in the bubble, write a `tab.snapshot.read` audit row, and store the untrusted block in the prompt |
| Extension command palette and list polish | `extension/tests/e2e/extension.e2e.ts` (command palette block) | zero, packed Chrome extension; Ctrl+K must show the six command groups, at least 25 item icons, and the sidebar shortcut hint, `open checks` and `open terminal` must switch the right panel tab, and the empty state and Escape must still work |
| Files panel auto-list and viewer | `extension/tests/e2e/extension.e2e.ts` (Files block) | zero, packed Chrome extension; the Files panel must list `demo.txt` without a query, show a count, filter and search, open the file in a line-numbered viewer, toggle word wrap, close the preview back to the tree, grep `demo.txt:2` behind the content-search disclosure, render `report.pdf` in a PDF iframe, and render `analysis.ipynb` cells plus a raw JSON toggle |
| Rich transcript rendering and tab activity | `extension/tests/e2e/extension.e2e.ts` (`chart sample` block) | zero, packed Chrome extension and fake Codex app server; a note callout, nested bullets and numbers, an 8-mark bar chart with legend hide and show, hover readout, Show code toggle, 4-row Data table, ui stats and progress, checklist 0 to 1 of 2 done, slider readout January 1 to June 21, prompt button filling the composer, and a URL button opening a fixture tab through the broker into a Browser tabs row that turns Loaded then Closed before Clear |
| Mermaid diagrams in the transcript | `extension/tests/e2e/extension.e2e.ts` (`mermaid sample` and `mermaid math` blocks) | zero, packed Chrome extension and fake Codex app server; a flowchart must draw at least 3 `.pele-node` shapes with the Prompt, Harness, and Thread labels, Show code must swap the SVG for the `A[Prompt] --> B{Harness}` source and back, Expand must open the full-window dialog with the drawn nodes, the flowchart title, 100% zoom, zoom in to 125% with a wider frame, fit back to 100%, keyboard `=` and `0` at 125% and 100%, Escape closing and returning focus to Expand, a canvas click reopening it, and an empty-stage click closing it, a sequence diagram must draw at least 3 `.pele-message` rows with Stream reply, a broken fence must show its reason and source with no SVG, and `mermaid math` must draw at least 3 `foreignObject` math labels with positive widths and MathML `msup`, `mfrac`, and `munderover` with no annotation |
| Markdown prose math in the transcript | `extension/tests/e2e/extension.e2e.ts` (`math sample` block) | zero, packed Chrome extension and fake Codex app server; 10 math spans must typeset 9 and keep 1 invalid, 3 display wrappers must scroll horizontally and take keyboard focus, 9 KaTeX HTML and MathML outputs must carry `msup`, `mfrac`, and `munderover`, the KaTeX font must apply, prices, shell variables, CJK names and prices, and code must stay literal, and no math may appear inside `code` |
| Task folder restore setup | `scripts/task_folder_restore_setup_probe.py` | zero, CLI; a trusted setup writes a marker at create, the checkout is removed, and `worktrees --restore` must run the setup again and report completed |
| Task folder skips an unreadable repository | `scripts/task_folder_skip_probe.py` | zero, CLI and real TUI; a missing path and a bare-repository container are left out and named in the JSON, the marker, and the `/worktree` notice, and a plan with none readable fails without a folder |
| macOS zsh login terminal | `scripts/login_shell_probe.py` | zero, real TUI; a temp `.zprofile` marker must appear after `/term` with `SHELL=/bin/zsh`, proving the pane is a login shell |
| Synchronized-output frame hold | `scripts/sync_output_probe.py` | zero, real terminal pane; a DECSET 2026 frame must not show its first line until the terminator arrives, then both lines appear |
| Fast-exiting PTY output | `scripts/pty_fast_exit_probe.py` | zero, real TUI; twelve `/term /bin/echo PTYFASTnn` rounds must render every marker, close with Ctrl+G, and return to the composer; macOS loses unread pty output when the last slave closes, so the reader holds the parent slave until the child exits and the master buffer drains |
| Terminal scrollback search toggles | `scripts/terminal_search_probe.py` | zero, real terminal pane; the default search folds case, tab makes it exact, ctrl+r reads a regular expression, and an invalid pattern is reported in the pane footer |
| MCP tool arguments in a tool row | `scripts/mcp_args_probe.py` | zero, fake Codex app server; an mcpToolCall with a query and an include array must render the keyed arguments while it runs and after it completes |
| Codex CLI upgrade respawn | `scripts/codex_upgrade_probe.py` | zero, fake Codex app server; two turns in one thread with the CLI file replaced between them require one v1 spawn and one v2 spawn |
| ACP pre-tool reply order | `scripts/acp_pre_tool_probe.py` | zero, fake Antigravity ACP server; two message ids around one tool row require the pre-tool reply above the tool and the final reply below it in both the live and reloaded screens |
| ACP reasoning effort | `scripts/acp_effort_probe.py` | zero, fake configured ACP agents; `/effort high` must reach the advertised `thinking_level`, the banner must name `@high`, and an agent with no level must show the notice |
| ACP command output tails | `scripts/acp_command_output_probe.py` | zero, fake Antigravity ACP server; content, stdout and stderr, byte arrays, wrapped and nested arrays, the newest stream, string commands, next-line forms, the last carriage-return frame, erased lines, charset resets, search and fetch text, sanitized commands, and the 200-character cap all settle in the real TUI rows |
| Composer readline keys | `scripts/composer_readline_probe.py` | zero, real TUI; ctrl+a moves to the line start, ctrl+w deletes a word, ctrl+u clears, and alt+b moves to the word start |
| Composer draft caret | `scripts/composer_draft_caret_probe.py` | zero, real TUI; two tabs keep their drafts and mid-draft carets across Alt+1 and Alt+2, so a marker typed after switching lands at the saved character instead of the end |
| Unicode keymap binding | `scripts/unicode_keymap_probe.py` | zero, isolated home and repo with `{"keymap":{"command_palette":"ctrl+в"}}`; Kitty CSI u Ctrl+в and Ctrl+В open the palette, Ctrl+K stops opening it, `/keymap` captures Ctrl+ф for `expand_diffs`, config keeps both bindings, and Ctrl+в still opens after capture |
| Composer send shortcut | `scripts/send_shortcut_probe.py` | zero, fake Codex app server; `/settings` sets `send shortcut` to `ctrl-enter` and writes `sendShortcut`, plain Enter adds a newline while Ctrl+Enter sends and the running hint names the chord, a completion still takes plain Enter, `ctrl-enter-multiline` sends one line on Enter and needs Ctrl+Enter after a break, `shift-enter` sends on Shift+Enter, and the default still sends on Enter |
| ACP background terminal exit | `scripts/acp_background_exit_probe.py` | zero, fake Antigravity ACP server; a zero-exit row drops at the exitStatus event before turn end, a nonzero exit keeps one row naming `exit 3` after the turn completes, and the failed row is not counted as running |
| ACP stale updates before the next prompt | `scripts/acp_stale_update_probe.py` | zero, configured fake ACP agent; a trailing message chunk and idle `state_update` sent after turn 1's reply must not end turn 2 or appear in its transcript, and turn 2 completes on the agent's held reply |
| Provider goal status lifecycle | `scripts/goal_status_probe.py` | zero, configured fake ACP agent; active, blocked, budget-limited, usage-limited, paused, resumed, and complete goal frames must update the status bar, stored status, frozen clock, `/status`, `/goal`, and prompt prefix rules |
| Goal checks and last check | `scripts/goal_check_probe.py` | zero, fake Claude command override; injected check-in and Stop-hook frames must count only for the current objective, replace the last reason, keep a live status, reopen a complete goal to active, reset on a new objective, and show in the status bar, `/status`, and `/goal` |
| ACP background hold settles | `scripts/acp_background_hold_probe.py` | zero, fake Grok ACP server; a terminal that never exits holds the turn, a one second hold expires it, the settled notice names the running count, the command row stays, and the next prompt echoes |
| ACP idle background pump | `scripts/acp_idle_background_probe.py` | zero, fake Grok ACP server; a terminal on the roster holds the turn's hold grace, the row and the background sleep inhibitor stay while it runs, a late terminal exit after settle clears the row and releases the inhibitor, and the next prompt replies (8/8 at `acp-idle-background-1798705444-67186`) |
| ACP wake turn | `scripts/acp_wake_turn_probe.py` | zero, fake Grok ACP server; a self-started reply sent after the turn settled opens an inferred wake turn that shows on screen, is stored under turn 2 with no user message, settles on the quiet timer, re-arms the idle pump, and still takes the next prompt; a third prompt stopped with Ctrl+C shows the trailing chunk is ignored during the stop grace and a later chunk opens turn 5 (9/9 at `acp-wake-turn-1798756964-77986`) |
| ACP Kimi wake dialect | `scripts/acp_kimi_wake_turn_probe.py` | zero, configured fake `kimi` ACP agent; a closing `usage_update` ends each inferred wake turn before the 6 s quiet timer, the first wake turn settles the prompt's running background roster, a task started during the second wake turn stays pinned, the third wake turn settles it, and all three wake turns store completed assistant text with no user message (11 checks) |
| ACP OpenCode wake dialect | `scripts/acp_opencode_wake_turn_probe.py` | zero, configured fake `opencode-acp` ACP agent; each inferred wake turn ends on the 2 s quiet timer, a `usage_update` during the second wake turn leaves it open, the first wake turn settles the prompt's running background roster, a task started during the second wake turn stays pinned, the third wake turn settles it, and all three wake turns store completed assistant text with no user message (12/12 at `acp-opencode-wake-turn-1798766929-93867`) |
| Claude steer backgrounds a foreground tool | `scripts/claude_steer_background_probe.py` | zero, fake Claude stream-json process; a running Bash row receives a steer, the fake log shows the user message followed by a `background_tasks` control request for the tool, and the turn completes |
| Skills completion | `scripts/skills_completion_probe.py` | zero, isolated `HOME`, `BATON_HOME`, and `CLAUDE_CONFIG_DIR`; `/skills ` offers the scanned skill names, a typed prefix narrows the list, Tab fills the name, and Enter opens the picker filtered to it; a `user-invocable: false` skill is never offered |
| Remote skills registry | `scripts/skills_registry_probe.py` | zero, local HTTP index and archive; search, pinned project and global installs, idempotent repeat, a project update that rewrites the copy, an update without `--project` refusal, a checksum refusal, and a real TUI leg that opens `/skills`, browses with `s`, filters, installs with Enter, and updates with `u` |
| Worker skill dispatch | `scripts/worker_skill_dispatch_probe.py` | zero, fake Claude harness; a role mention before the dispatch offset stays literal, a task mention after it becomes `/name`, and an unset offset keeps the composer behavior |
| Blockquoted and code skill mentions | `scripts/skill_blockquote_probe.py` | zero, fake Claude stream-json process; a blockquote-only submit, a fenced-code-only submit, and a steer that quotes `$demo` reach the harness literal, a blockquote followed by a real `$demo` mention still becomes `/demo <quoted text>` with the quote kept in the arguments, a prompt with inline and fenced `$demo` code and a real prose `$demo` becomes `/demo` with the code kept literal, and the fake log proves the exact prompt sequence |
| Claude skill overrides | `scripts/skill_overrides_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, and `CLAUDE_CONFIG_DIR`; a commented, trailing-comma global `settings.json` with `skillOverrides` `off` hides `demo` from `/skills` while keeping `keeper`, a submitted `$demo` stays literal, and a project `settings.json` with `on` re-enables the `/demo` dispatch; the fake log proves the exact prompt sequence |
| Claude skill frontmatter invocation keys | `scripts/skill_frontmatter_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, and `CLAUDE_CONFIG_DIR`; a skill with `user-invocable: false` is hidden from `/skills` and its `$name` mention stays literal, a single-quoted `'user-invocable': false` key hides its skill the same way and stays literal, a double-quoted `"description"` key shows its description in `/skills`, an earlier mention of a `disable-model-invocation: yes` skill becomes `/only [The user invoked this skill. Follow the instructions at: <SKILL.md>]`, and the trailing manual skill still dispatches as `/only` without the annotation; the fake log proves the exact prompt sequence |
| Claude enabled plugins | `scripts/plugin_settings_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, `CLAUDE_CONFIG_DIR`, and every harness home; a project `settings.json` enables a plugin from `installed_plugins.json` in `/skills`, a local `false` and a non-boolean value hide it, local `true` re-enables it, a commented config `settings.json` is read, and a malformed `enabledPlugins` file is ignored as a whole; the picker screens prove each layer |
| Claude plugin linked worktrees | `scripts/plugin_worktree_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, `CLAUDE_CONFIG_DIR`, and every harness home; a project-scope record for the main checkout appears in `/skills` from a linked worktree, a nested directory, and a symlinked worktree cwd, a `local`-scope record matches too, an unrelated folder and a decoy worktree with a mismatched backlink get only the user fallback, and the picker screens prove each case |
| Claude synced and inline plugin buckets | `scripts/plugin_buckets_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, `CLAUDE_CONFIG_DIR`, every harness home, and cleared `CLAUDE_CODE_*` overrides; the signed-in account's synced bucket lists its normal and generation-two plugin skills in `/skills` while another account's bucket stays absent, `pstack@synced: false` hides one synced skill, `syncClaudeAiPlugins: false` hides the whole bucket while an inline `--plugin-dir` plugin stays, and `acme@inline: false` hides the inline plugin; the picker screens prove each case |
| Claude skill session hooks | `scripts/claude_skill_hooks_probe.py` | zero, fake Claude stream-json process with isolated `HOME`, `BATON_HOME`, `CLAUDE_CONFIG_DIR`, and every harness home; a hook skill's `/guard` turn and its follow-up share one `claude` pid while a plain skill's `/plain` turn and its follow-up start a new process each, three starts in all |
| Managed policy provider allowlist | `scripts/policy_provider_probe.py` | zero, drives `/switch` and `/multi` under a policy |
| Greeting in default orchestrate mode | `scripts/greeting_probe.py` | one small Codex turn |
| Provider approval choices and Antigravity questions | `scripts/approval_probe.py` | zero, fake ACP agent |
| User-input and elicitation questions | `scripts/question_probe.py`, `scripts/question_multiline_probe.py`, `scripts/question_single_line_probe.py`, `scripts/antigravity_elicitation_probe.py` | zero, fake Codex app-server and fake Antigravity ACP agent |
| MCP task progress row | `scripts/mcp_progress_probe.py` | zero, fake Codex app-server; a task-backed `mcpToolCall` reports `item/mcpToolCall/progress` and the running row shows it |
| Codex and Claude image attachments | `scripts/image_attachment_probe.py`, `scripts/claude_image_attachment_probe.py` | zero, fake Codex app-server and fake Claude stream; checks the picker, compact attachment row, inline half-block preview, stripped marker, Codex `localImage`, and Claude base64 `image/png` block |
| Codex plan and `/plan` overlay | `scripts/plan_probe.py` | zero, fake Codex app-server |
| MCP stdio handshake and read-only tools | `scripts/mcp_probe.py` | zero, seeds an empty thread with `baton new` |
| MCP thread read paging | `scripts/thread_read_probe.py` | zero, isolated store with a live reply and a stored-compaction transcript; `baton mcp --read-only` pages `baton_messages` with `before` back to the oldest row, proves live only on the newest page, refuses a bad cursor, and checks the description and initialize instructions |
| MCP thread failure status and wait | `scripts/mcp_thread_status_probe.py` | zero, isolated store with failed, running, and completed turns; proves provider reset parsing, pinned and active profile cooldown fallback, null non-usage and completed fields, exact missing-thread wording, no wake fields on a timed-out wait, and CLI JSON and text parity |
| Live host, remote TUI, and MCP guest | `scripts/remote_tui_probe.py`, `scripts/remote_submit_probe.py`, `scripts/remote_approval_probe.py`, `scripts/remote_question_probe.py`, `scripts/host_client_probe.py`, `scripts/socket_trust_probe.py`, `scripts/trust_queue_probe.py` | zero, fake hosts and temporary sockets |
| Remote queue list and single-item delete | `scripts/remote_queue_delete_probe.py` | zero, real `baton serve`, real `baton attach`, isolated home and SQLite seed |
| Queued drain identity across a stale echo | `scripts/drain_identity_probe.py` | zero, real `baton serve` socket; a seeded failed retry carries the same goal-prefixed text as a queued `continue`, the second and third retries hold the engine while the drain registers, the probe asserts the direct turn row was absent when the drain returned and started within 350 ms of the third retry return so its stale `UserEcho` is ordered before the drain rejection, and the rejection must restore raw `continue` exactly once with a restore audit row |
| Sleep inhibitor during a turn | `scripts/keep_awake_probe.py` | zero, fake Claude and a fake inhibitor; the turn guard starts with the turn, stops after it, and an empty override disables it; `background_task_probe.py` covers the second guard while a background roster is live; Windows uses a thread execution state hold, covered by `tests/windows_runtime.rs` |
| MCP login delegation | `scripts/mcp_login_probe.py` | zero, fake `codex`, `claude`, `cursor-agent`, `grok`, and `opencode` binaries; `/mcp login remote` runs the active thread harness's own login (Codex `codex mcp login remote`, Claude `claude mcp login remote`, Cursor `cursor-agent mcp login remote`, Grok `grok mcp login remote`, OpenCode `opencode mcp auth remote`) with the TUI suspended and shows the finished notice and a failed login's `/mcp toggle` notice, an Antigravity thread is refused with the harness notice and runs nothing, and a stdio server is refused (12/12 at mcp-login-1798716244-67976) |
| MCP sync configs | `scripts/mcp_sync_probe.py` | zero, isolated `HOME`, `CURSOR_HOME`, `GROK_HOME`, `GEMINI_HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, and `XDG_CONFIG_HOME`; `/mcp sync` writes a stdio and remote server to Antigravity, Claude, Codex, Cursor, Grok, and OpenCode configs and each installed CLI, including `agy`, reads its own config (mcp-sync-1798716190) |
| MCP live reply from a serve host | `scripts/mcp_live_text_probe.py` | zero, fake Claude and a real `baton serve` host; a standalone `baton mcp` messages read returns `LIVE_PARTIAL` during the turn and null after it |
| Remote live reply text | `scripts/remote_live_text_probe.py` | zero, fake Claude and a real `baton serve` host; `attach --messages` reads `LIVE_PARTIAL` during the turn, then sees `live` null and the stored final reply after it settles |
| MCP keychain token | `scripts/mcp_keychain_probe.py` | zero, fake `security` command; starts `baton mcp --http --token-keychain`, checks readiness, initialize with the stored token, 401 with a wrong token, and a clean exit |
| MCP HTTPS, scopes, and token reload | `scripts/mcp_https_probe.py`, `scripts/mcp_scope_probe.py`, `scripts/mcp_token_reload_probe.py`, `scripts/scoped_read_probe.py` | zero, local TLS server and temporary tokens; the HTTPS probe also opens `GET /mcp` and checks the SSE status, content type, and connected frame |
| MCP orchestration start | `scripts/mcp_orchestration_start_probe.py` | one small Codex API turn with `--require-live` |
| Composer soft wrap | `scripts/composer_wrap_probe.py` | zero, fake Codex; types past the composer width and proves the tail lands on a later composer row above the status line |
| Composer expand | `scripts/composer_expand_probe.py` | zero, real TUI; the input box is separate from the provider/meta line, a click expands it to six input rows, and an outside click or Escape collapses it without moving the draft row |
| Transcript pending row merge | `scripts/pending_row_probe.py` | zero, fake Codex app server and the real TUI; two turns must render each user prompt row once and keep one stored row per turn, and the pre-fix binary duplicates the rows |
| Prompt suggestion | `scripts/prompt_suggestion_probe.py`, `scripts/prompt_suggestion_providers_probe.py`, `scripts/prompt_suggestion_gate_probe.py` | zero, fake Claude CLI, fake Codex app-server, fake configured ACP agent; `promptSuggestions: true` must show the predicted next prompt in the empty composer with the Tab/Esc hint, Tab must fill the draft, Esc must clear the draft and re-offer the suggestion, Esc must dismiss it to `Ask anything` with `suggestion dismissed`, a second turn must show a fresh suggestion, and the flag must reach the harness; with the setting off no suggestion and no flag; Codex must request `thread/sample` with the native thread and turn ids, `turnTrigger: automation`, `effort: low`, the T3 instruction, and no `stream`; ACP must advertise `session.promptSuggestions: {}` at initialize, offer the all-text candidate, and withdraw on an unofferable update; a retried turn, a due scheduled turn, and a due automatic resume must start with no `thread/sample`, while a fresh human turn still requests exactly one and offers it |
| Session search ranking (`baton search`) | `scripts/search_ranking_probe.py` | zero, real CLI with an isolated store; title hits sort by the thread's last update including a title-only thread, while message-only hits keep message-id order |
| Session search folding (`baton search`, `/find`) | `scripts/search_fold_probe.py` | zero, isolated store and real PTY TUI; CLI and `/find` match accents, case, `straße`, decomposed Thai, Greek `οδοσ`, Sinhala `ක්‍ය`, composed jamo `ㄱㅏ` -> `가`, `ǣ` -> `ae`, and `ℤ` -> `z`, keep multibyte snippets whole, and exit cleanly |
| Codex archived sessions and `.jsonl.zst` rollouts (`baton import`) | `scripts/codex_archived_sessions_probe.py` | zero, isolated Codex home with an empty `sessions` folder and a flat `archived_sessions` folder holding one compressed rollout, one plain rollout, and non-rollout noise; `baton import --dry-run` lists both archived rollouts and ignores the noise, the import stores both threads, `baton search --all` finds the decompressed prompt, `--real-home` lists the smallest real archive id, and `--old-binary` lists no archived session |
| Copy response targets (`/copy`) | `scripts/copy_targets_probe.py` | zero, fake Codex app server; `/copy` opens the picker with the whole response, language-labeled code fences, a blockquote, nested quote code, a CRLF fence, and a plain tilde fence in source order, copies each target's exact bytes, wraps Up, cancels on Escape without copying, and keeps the row selected for a retry after a clipboard failure |
| Coordinator planning progress | `scripts/orchestrate_progress_probe.py` | one small real provider turn; proves the coordinator row, a planner attempt row, and the plan outcome row appear instead of a blank screen |
| Model picker provider actions | `scripts/model_picker_probe.py` | zero, fake Codex; proves `/model` lists the harness, the Add a provider and Browse the agent registry rows, and that the add row opens the agent form |
| Single-turn first feedback | `scripts/real_turn_display_probe.py` | one small provider turn; `--provider`, `--model`, `--permission`, `--mode`, `--settle-ms`, and `--home-seed` scope the run; records the row, `Thinking`, first-text, and final-reply times |
| Real Codex event-to-screen sync | `scripts/real_codex_sync_probe.py` | one small Codex API turn; routes `codex` through a timestamping shim and requires `Thinking` within 500 ms plus the tool row and reply within 1,000 ms of app-server stdout emit |
| Codex multi-response usage | `scripts/codex_usage_probe.py` | zero, fake Codex app server and the real TUI; two token-usage snapshots produce `out 90, cache 87%` in `/usage this`, not the newest response alone |
| Usage pricing table | `scripts/usage_pricing_probe.py` | zero, fake Codex and fake Claude in the real TUI; a cached LiteLLM table prices a Codex turn at the first-party bare-name rate (`~$0.03` in `/usage this`, `cost_source = model_priced` in SQLite, `cost_estimated: true` in `baton usage --json`), an unlisted model stays unpriced, and a provider-reported Claude cost of `$7.25` is kept without a tilde |
| Account usage | `scripts/account_usage_probe.py` | zero, fake Codex app server and the real TUI; the first `account/usage/read` returns a member summary and the second returns an empty result, so the picker must list the account row, show the lifetime, streak, and daily lines, and the command form must show the `codex login` hint |
| AltGr text in the composer | `scripts/altgr_probe.py` | zero, real TUI; Ctrl+Alt `@`, `[`, and `c` arrive as text through the kitty CSI-u encoding, and a doubled Ctrl+Alt+C does not exit |
| Read-only skill sources | `scripts/skills_sources_probe.py` | zero, temp `HOME` and `XDG_CONFIG_HOME`; `/skills` filters to OpenCode, Muse, Cursor, Grok, and Antigravity skills with their source labels |
| AltGr text in an overlay field | `scripts/altgr_overlay_probe.py` | zero, real TUI; the command palette filter accepts Ctrl+Alt `@` and a lone Alt does not type |
| Held key after a view transition | `scripts/key_guard_probe.py` | zero, real TUI; `/profile codex` followed by an Enter inside one second stays on the picker, and a deliberate Enter after the window applies the profile |
| Cooling profile advance after a usage limit | `scripts/profile_cooldown_probe.py` | zero, seeded store and the real TUI; `/profile` labels and refuses the cooling row, Enter applies the next profile, `/new` advances `activeProfiles`, CLI `baton new` advances it too, and a `/limits` snapshot reporting room with a reset three hours ahead clears the stored cooldown so the row is usable |
| Keyboard transcript selection | `scripts/transcript_select_probe.py` | zero, fake Claude; seeds three reply lines, then proves F7 selection, a one-line copy, and an anchored two-line copy in the real TUI |
| Assistant citations | `scripts/assistant_citation_probe.py` | zero, fake Claude and a no-steer configured ACP agent; F7 selection plus `q` quotes an assistant reply, the provider receives `[assistant-quote-1]` with an escaped `<assistant_citations>` block and no raw link, a quoted `$demo` stays literal while a comment or prose `$demo` dispatches, the stored row and a rejected steer keep the raw link, and the transcript shows a readable quote |
| Keyboard URL opener | `scripts/url_opener_probe.py` | zero, fake Claude and a fake opener; seeds a reply with a link, opens F7, presses `o`, proves the override received the exact trimmed URL, then proves `y` still copies the line |
| Bidi transcript display and logical copy | `scripts/bidi_transcript_probe.py` | zero, fake Claude; seeds Hebrew prose and a balanced-parenthesis URL under `BATON_BIDI=1`, checks the screen is reordered, copies with F7, and requires the clipboard to keep the logical order with no visual-order text |
| Store page reclaim | `scripts/store_vacuum_probe.py` | zero, creates a fresh store, fills 20 rows of 32 KiB, runs `baton rewind`, and requires incremental auto-vacuum, a zero freelist, and a smaller database file |
| Store schema seal | `scripts/store_schema_seal_probe.py` | zero, creates a schema-41 store with `--previous-binary`, requires the new binary to migrate to schema 42 and write a matching `schema_seal`, keeps the seal on a second open, repairs a dropped column after external DDL and reseals at the new cookie, the previous binary refuses with `schema_too_new` and leaves the store untouched, and the TUI renders `/status` on the migrated store and exits cleanly on `/quit` |
| OpenCode reasoning variants | `scripts/opencode_effort_probe.py` | zero, fake OpenCode v2 server and the real TUI; `/switch opencode` lists only the model's reported variants (`default`, `low`, `high`), picking `high` stores it and the turn sends `model.variant` on session create and model select with a quiet read-back, `/effort max` names the valid choices, a model with no reported variants accepts `max` through the provider ladder, and returning to the listing model drops it on the next turn with the notice and no variant |
| Command palette | `scripts/palette_probe.py` | zero |
| Snippets picker and insertion | `scripts/snippets_picker_probe.py` | zero, drives `/snippets` with a project command |
| GitLab merge request creation | `scripts/gitlab_pr_probe.py` | zero, fake `glab` and the real `/git` picker |
| GitLab merge request checks, review, and merge | `scripts/gitlab_lifecycle_probe.py` | zero, fake `glab`, real `/git checks`, `/git review approve`, and `/git merge squash` |
| Merge confirmation fit | `scripts/merge_confirm_fit_probe.py` | zero, opens `/git merge` against a fake `gh`, resizes to 50x20 to refuse Enter, then 120x40 to prove the merge runs |
| Tab command | `scripts/tab_command_probe.py` | zero, real TUI; proves `/tab` offers close and both moves, `/new` opens a second tab, move reorders the strip, close keeps the thread and switches panes, and closing the last tab starts a new thread |
| Worker tabs and tab clicks | `scripts/orchestrate_worker_probe.py`, `scripts/tabs_probe.py` | zero, fake Codex; three workers start out of order, their tabs keep plan order, SGR clicks open worker 1, worker 2, and worker 3, a click on the worker 2 orchestration row opens that worker, and every switch stays under 100 ms. The tabs probe opens ten tabs, proves the sliding strip keeps the active tab visible with `...` markers, and proves Tab wraps from tab 10 to tab 1 and Shift+Tab returns |
| Back and forward view history | `scripts/view_history_probe.py` | zero, real TUI; opens three tabs, Alt+Left and Alt+H walk back and Alt+Right and Alt+L walk forward with no-earlier and no-later notices, Tab records a visit, a new visit after going back clears the forward history, a closed tab is forgotten, and an open picker blocks navigation until Esc |
| Split panes and per-thread layouts | `scripts/pane_probe.py` | zero, real TUI; proves `/pane` opens the picker, the swap and close, a third tab restoring its own secondary pane after a switch away and back, a nested split where the terminal sits below the secondary thread, ctrl+b returns the keys to the composer, `/pane term-narrower` and `/pane term-reset` move the divider, an SGR mouse drag moves the secondary divider and is checked by the pane header position, and closing tabs with panes leaves the remaining thread without a self-pair |
| Roles editor | `scripts/roles_picker_probe.py` | zero, real TUI; opens `/roles`, proves `e` creates the selected prompt, `h` creates owner-only `roles.json`, both notices appear, and the picker names the actions |
| OpenCode images | `scripts/opencode_image_probe.py` | zero, fake OpenCode HTTP server; stages `/image shot.png`, sends a prompt, and checks the staged notice, attachment row, reply, prompt text, one `file` part with `image/png`, `shot.png`, a local `file://` URI, and no marker |
| Clipboard image paste | `scripts/clipboard_image_probe.py` | zero on macOS, real TUI; seeds the macOS clipboard from a PNG, presses Ctrl+V and asserts the staged notice and attachment row, then clears and runs `/image paste` to stage it again |
| MCP OAuth | `tests/mcp_oauth.rs` | zero, real `baton mcp --http` plus a local issuer; checks the protected-resource document, the 401 `resource_metadata` challenge, a read token hiding fork, an operate token listing it, and wrong-audience and expired tokens getting 401 |
| MCP token registry | `scripts/mcp_token_registry_probe.py` | zero, real `baton mcp --http --token-registry`; checks the health endpoint, a read token hiding and refusing fork, an operate token listing fork and reaching it, an unknown token's 401 challenge, and SIGHUP revoking a removed token while keeping the remaining one |
| Cursor plan usage | `scripts/cursor_usage_probe.py` | zero, fake Cursor agent plus a local dashboard server; seeds a `CURSOR_HOME/auth.json` JWT, runs `/limits`, and checks the plan, Cursor-models, other-models, and on-demand rows, the session cookie, the origin and referer headers, and the summary path |
| Grok subscription limits | `scripts/grok_usage_probe.py` | zero, fake Grok binary plus a local billing server; seeds `$GROK_HOME/auth.json`, runs `/limits`, and checks the weekly and monthly rows, the plan label, the bearer token, the CLI auth header, the user id header, and the billing path |
| Claude subscription limits | `scripts/claude_usage_probe.py` | zero, fake Claude binary plus a local usage server; seeds a Claude credentials file, runs `/limits`, and checks the five-hour and seven-day rows, the reset countdown, the plan label, the bearer token, the OAuth beta header, the Claude user agent, and the request path |
| OpenCode files | `scripts/opencode_file_probe.py` | zero, fake OpenCode HTTP server; stages `/file notes.txt` and `/file report.pdf` in one prompt and checks both staged notices, both transcript rows, the reply, the prompt text, two `file` parts with `text/plain` and `application/pdf`, the exact names, local `file://` URIs, and no marker |
| Checkpoint replacement refs | `scripts/replacement_ref_probe.py` | zero, fake Claude; stages a tree-to-blob Git replace ref, runs one turn, and requires `/review` to show the original-to-agent diff and exactly one checkpoint |
| OpenCode local usage | `scripts/opencode_usage_probe.py` | zero, fake `opencode stats`; drives `/limits` in the real TUI and checks the local plan label, sessions, messages, days, input/output/cache tokens, cost, snapshot age, and that the command ran |
| Linear CLI task | `tests/core.rs` `linear_task_cli_*` | zero, real `baton task --linear ENG-123 --json` against a mock GraphQL server and a local git origin; checks the identifier, title, branch, repo, setup JSON, the auth header, and the settled-issue refusal before a worktree |
| Linear issue picker | `scripts/linear_picker_probe.py` | zero, mock GraphQL and a local git origin; proves bare `/task linear` lists the assigned open issues, hides a settled issue, shows the identifier, title, state, and actions, and starts the picked issue with one list request and no second fetch |
| Linear task | `scripts/linear_task_probe.py` | zero, mock GraphQL and a local git origin; proves `/task linear ENG-123` shows the ready notice, prefills the title, body, and URL, creates the `linear-eng-123` worktree, and sends the key and identifier |
| ACP images | `scripts/acp_image_probe.py` | zero, fake ACP agent; stages `/image shot.png`, sends a prompt, and checks the captured `session/prompt` text block, one base64 PNG block, the exact payload, and no marker |
| ACP prompt session retention | `scripts/acp_prompt_retention_probe.py` | zero, fake configured ACP agent; settles idle before the prompt reply, proves the late read succeeds, then proves the session is rejected after the reply |
| Env-file secrets | `scripts/env_file_secret_probe.py` | zero, real `baton secret check --json`; proves the private-file source, environment precedence, shared-file refusal, symlink refusal, silent missing file, relative-path refusal, and that no value reaches the output |
| Key command secrets | `scripts/secret_command_probe.py` | zero, real `baton secret check --json`; proves a successful command, exit-code, empty and multi-line refusal, timeout bound, environment and env-file precedence with the command skipped, and that no value reaches the output |
| Diff typography | `scripts/diff_typography_probe.py` | zero, fake Claude harness that edits a Rust file in a throwaway git repo; checks the diff header and rows, the green add sign, the red remove sign, and distinct keyword, number, and string colors inside the tinted rows |
| Transcript typography | `scripts/typography_probe.py` | zero, fake Claude harness with truecolor enabled; checks the composer's amber slash-command, lavender `@` mention, underlined link, and tinted inline-code colors, the assistant body gutter, word-boundary wrapping, a whole long word, hanging list continuations, heading-level colors with inline code and bold, nested emphasis, a link label with inline code, checkboxes, nested bullet and ordered/sub-numbered colors, table inline markup and full-width characters, link folding, multi-color code tokens, and the worked-for footer |
| Narrow table records | `scripts/table_records_probe.py` | zero, fake Claude harness at 36 columns; checks a six-column table becomes labeled records, keeps every value, hides raw pipes and the grid separator, and leaves following prose intact |
| File mentions and absolute paths | `scripts/file_ref_probe.py` | zero, real TUI; checks ranked project mentions, directory narrowing, `@./My File` and `@./src/ma` matching the unprefixed rows and accepting without reopening, `@./ My File` and `@@ My File` staying prose, `@My Café` offering the accented directory, `@@src` accepting to `@src/` and narrowing to `@src/main.rs `, an email address staying literal, a model mention matched by harness and model words past a space with the picker staying open across the space and inserting the bare `model:<provider>/<model> ` form, `meet @ 5pm` staying prose, a spaced file name matched literally without a reopened picker after accept, and an absolute path offered as an absolute file and inserted unchanged |
| Read-only file preview | `scripts/file_preview_probe.py`, `scripts/files_preview_probe.py`, `scripts/files_line_target_probe.py`, `scripts/quick_open_probe.py` | zero; the first drives `/preview README.md`, PageDown, End, Esc, and `/files` Ctrl+P and checks the numbered snapshot, scrolling, the picker entry, and unchanged thread and message counts; the second proves the live picker preview appears before Enter, names the manual action, shows a line count, and replaces the preview after Down; the third drives `/files src/app.py:12:`, `/files main.go:12:5:`, `/files notes\:12#L3`, the en dash forms of the `src/app.py:12-20` and `src/app.py#L12-L20` range queries, and `/preview src/app.py:12:` in a fresh isolated home and checks the picker heading line, the inserted `path:line`, the dropped column, the en dash range opening at its first line, a literal listed file whose cleared query keeps only that file, a preview reload (`r`) that keeps a listed `notes:12`-style name, and the preview range starting at the requested line; `quick_open_probe.py` pins ripgrep to sorted output, proves an exact path end outranks a longer filename prefix in a small picker, and proves a 20,001-file capped picker finds, ranks, and inserts a path and a filename that exist only past the cap |
| Usage scope and grouping picker | `scripts/slash_sweep.py` | zero |
| Harness versions and update paths | `scripts/doctor_probe.py` | zero, fake harnesses for Homebrew, npm, self-update, and unknown, plus a fake npm; `/doctor` opens before the probe runs, lists all four styles, `/doctor codex` shows the focused version, package, and update command, `u` opens the picker, Enter runs `npm install -g @probe/codex@latest`, the npm argv is recorded, and the report returns with version 9.9.9 and the output tail |
| One-shot terminal command and Terminal mode | `scripts/shell_mode_probe.py` | zero, drives the real TUI and checks the clean terminal card with no duplicate banner, the orchestrator-thread block, `terminal` status badge, `$` prompt, output gutter, exit status, persisted rows, and thread count |
| Structured tool rows | `scripts/tool_row_probe.py` | zero, fake Claude harness; checks the shell launcher is hidden, the action and detail share one row, the assistant identity sits between the tool row and the reply, and the stored message keeps the raw label |
| Tidy shell command rows | `scripts/tidy_command_probe.py` | zero, fake Claude harness; ten setup shapes (comment, set, inline set, backtick, line continuation, cd chain, assignment only, Windows cd, setup only, escaped assignment) must each paint one exact `✓ shell` row, no raw setup text may remain, and no extra shell row may appear |
| Declined tool outcome | `scripts/codex_declined_tool_probe.py` | zero, fake Codex app-server; a declined command with a sentinel exit code, a failed command, and a declined patch must show `⊘ ... declined` with no exit code, keep `exit 2` on the failed row, store `⊘` in the transcript, and add no diff |
| Collapsed tool output wrap and resize | `scripts/tool_wrap_probe.py` | zero, fake Codex app-server; the collapsed row is one line, ctrl+t expands the output, and the output reflows at 100, 48, and 120 columns with no line wider than the terminal |
| Background commands and Input | `scripts/background_task_probe.py` | zero, fake Claude harness; sends a background roster and a wait marked `needsUserAction`, checks the command and Input rows, status badge, and composer notice, the turn and background inhibitors start and release, then checks the roster clears when the turn ends |
| Single slash command or status frame | `scripts/tui_probe.py` | zero |
| Slash argument choices and completion | `scripts/slash_probe.py` | zero |
| Every registered slash command and argument variant | `scripts/slash_sweep.py` | zero; use `--fresh` for one TUI and store per command, or `--only <text>` to narrow a fresh run |

| All advertised harnesses with API or an explicit account block | `scripts/harness_matrix_probe.py` | four small API turns; the live Claude turn is opt-in and Cursor is capability-only |
| Orchestrate dispatch visibility and worker deep dive | `scripts/orchestrate_worker_probe.py` | one small Codex worker turn; writes a plan file, runs one worker, and opens its thread with `/workers` |
| Worker model not found | `scripts/worker_model_hint_probe.py` | zero, fake Codex app server; the run fails with the provider error and the CLI/model hint, and the CLI exits instead of hanging |
| Worktree clone cancellation | `scripts/worktree_cancel_probe.py` | zero, a never-answering local HTTP server and a post-checkout clone; Ctrl+C shows the cancelled notice, finishes in 0.54s, and leaves both checkouts, branches, and worktree records clean |
| Startup to first frame | `scripts/startup_frame_probe.py` | zero, warm PTY launches; exec to the composer p50 22.29 ms and p95 28.18 ms over 15 samples against the 250/500 ms budget |
| Project MCP visibility, add, remove, and toggle view | `scripts/mcp_project_probe.py` | zero, a project `.mcp.json`; list shows the project row and marker, add keeps both, remove leaves the original, and the toggle view shows the project row read-only (11 checks) |
| Codex file mention | `scripts/codex_file_probe.py` | zero, fake Codex app server; `/file` stages notes.txt, the transcript shows the attachment, the `turn/start` input carries a relative `mention`, and the text drops the marker (5 checks) |
| Claude file document | `scripts/claude_file_probe.py` | zero, fake Claude stream-json CLI; `/file` stages report.pdf, the user content carries a base64 `document` block, the text drops the marker, the transcript shows the file, and the log has no home path (6 checks). A live Claude 2.1.332 turn through API returned `CLAUDE_DOC_OK` for the same block at `claude-doc-live-1797161411` |
| Auto-memory dual write | `scripts/auto_memory_probe.py` | zero, isolated Claude and Codex config homes; `/memory` toggles Auto-memory off, Claude keeps `theme`, Codex keeps `model` and `memories.version`, and both gain the disabled keys (8 checks) |
| Ordinary-conversation follow-up with prior context | `scripts/orchestrate_followup_probe.py` | six small Codex API turns, eight with `--review`; two coordinator-planned TUI runs, checks the second planner names the first file and both worktrees contain their files; `--review` also requires both runs completed with an approved reviewer verdict |
| Answer-to-screen sync for Codex, Claude, ACP, and OpenCode | `scripts/harness_reply_sync_probe.py` | zero; one fake harness per adapter family records the send time for `SYNC_OK` |
| Idle CPU and redraw scheduling | `scripts/idle_cpu_probe.py` | zero; five two-second windows at the composer or with a quiet `/term` pane open |
| Idle and turn RSS, plus a clean quit | `scripts/rss_turn_probe.py` | one small provider turn; pass `--binary` to measure the installed release |

The slash sweep prints its own case count in `summary.json`, so this map never repeats the number and cannot go stale when a case is added; `ci/selftest.sh` rejects a restated count. Run it with `--fresh` for an authoritative per-command result: every command gets a new TUI, store, and git checkout, so a picker, mode change, or draft row cannot leak into the next screen. `--only <text>` narrows a fresh run to matching commands; the single-session mode remains a fast smoke pass. The latest recorded run on 2026-11-28 at commit `0aff17c` used binary `54b429ab57aa154a8a2ab96eae3d781d43701a8f4499dac8f47a45a0dbf3adc3` and wrote evidence to `local_docs/verification/evidence/slash-sweep-1795861488`.

Every probe accepts `--binary` (default `~/.cargo/bin/baton`) and `--evidence-dir`. To run it against a change before merge, pass `--binary target/debug/baton`.

Model-turn policy:

- Use the cheap configured default, never a premium model, for the probes that need a turn.
- Never run a live Claude turn without the user's explicit confirmation.
- Prefer the OpenCode 401 fixture when the workflow only needs a thread, a failed turn, and a native message id.

## State-machine gates

Run every formal gate from the repository root. Put a JDK 21 on `PATH` first; the Homebrew path on macOS is shown. The runner bounds each gate, keeps one log per gate under `local_docs/verification/.state-machine-runs`, reports every failure instead of stopping at the first, and exits non-zero when any gate failed.

```sh
export PATH="/opt/homebrew/opt/openjdk@21/bin:$PATH"
bash scripts/run_state_machines.sh
```

Use `--only <substring>` for a focused run, and `BATON_STATE_MACHINE_BUDGET=<seconds>` to change the per-gate budget. Keep the summary log under `local_docs/verification/evidence/formal-<sha>-<timestamp>.log`. A gate has a real config that must pass and at least one mutation that must fail. Read its `SKILL.md` before changing the flow it models.

## After merge

Reinstall from the repository root, then run the installed binary through the journey you changed and check for leftovers:

```sh
cargo install --path . --force --locked
installed=$(command -v baton)
"$installed" --version
"$installed" ps --json
```

Run the installed binary by the path `command -v baton` returns, not a relative path. The cargo and Homebrew installs can differ; check the version and source commit before trusting a manual result.

## Feature map

Start with `features/README.md`. Each file names the user path, the drive command, and the observable end state. The files for `/agents`, `/queue`, `/git review` and `/git merge`, `/auth <provider>`, approval choices, provider questions, `baton agents -t`, and `baton_agents` cover the surfaces added after the first feature map. Add a feature file when a new user-facing command or state is added; do not weaken a journey to make it pass.

## Gotchas

- The first TUI frame can race the PTY setup. Wait for `Ask anything...`, then keep draining the PTY during the warmup. A bare sleep lets the redraw loop fill the output buffer and block the app before it reads the command.
- Do not set the PTY master non-blocking. On macOS that can leave the child's stdin effectively non-blocking, and crossterm consumes only the first byte of a command.
- The screen parser consumes the whole ANSI stream from startup, so a forced resize is not required. Resizing immediately after typing can race the command.
- `/status` renders as a notice above the composer. It wraps at the terminal width, so assert a short stable substring.
- A temporary home starts with no threads. Use `--expect "thread:"` as well as `--expect "adapters:"` when you need both.
- `baton doctor` reads the real harness config directories for provider readiness even with a temporary `BATON_HOME`; that is intentional. The baton database and thread count are isolated.
- Do not point the PTY at a live baton session the user is already using.
