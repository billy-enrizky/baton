# Billing mode picker

## Sub-features
- `/auth` opens a scrollable picker with a subscription row and an API row for every harness in `PROVIDERS`.
- An API row names the configured key variable and whether it resolves, for example `key CODEX_ICA_API_KEY` or `missing XAI_API_KEY`.
- The current mode carries a `●` marker, only the selected row carries `❯`, and the header always shows the selected position and the total, for example `1/12`.
- Enter on a subscription row saves the mode and starts that harness's own browser sign-in. The row names the exact handoff: Codex runs `codex login | opens browser`, Claude Code runs `claude auth login --claudeai | opens browser`, Cursor runs `cursor-agent login | opens browser`, Grok runs `grok login --oauth | opens browser (loopback)`, OpenCode runs `opencode auth login | provider picker, then browser`, and Antigravity answers the ACP `authenticate` request named `oauth-personal` through `ACP Google sign-in | opens browser`. The Claude flag pins the subscription page and the Grok flag forces the browser loopback flow instead of device-code authentication. Baton removes `NO_OPEN_BROWSER` from the Cursor sign-in child, so the browser window opens even when the shell sets the suppressor.
- Enter on an API row opens the API source picker instead of writing a mode: `use saved credentials` when a key already resolves, then `direct API key`, `Amazon Bedrock`, `Vercel AI Gateway`, `Azure OpenAI`, and `third-party endpoint`. A source that the harness cannot use stays visible with its reason, for example `Amazon Bedrock | unavailable: Bedrock is a Claude deployment only`.
- Every source opens a guided form with a masked key field. Direct collects the key. Bedrock collects the AWS region and an optional profile. Vercel, Azure, and third-party collect the key and an endpoint, with the Vercel endpoint prefilled. Nothing is written until every required field validates, and a submitted recipe writes the key to the OS keychain when available (`apiKeyKeychain`) or inline (`apiKey`) with a notice, plus `apiEnv`, `apiSource`, and the API mode together.
- A malformed `config.json` keeps the picker open and names the parse error.
- `/login <provider>` runs the same sign-in map as a subscription choice and writes no billing mode; `/login` opens a picker with every harness. Its rows show `run <command> | <browser step>`, so the browser handoff is visible before Enter.
- `/logout` opens a sign-out picker with every harness and runs that harness's own command: `codex logout`, `claude auth logout`, `cursor-agent logout`, `grok logout`, or `opencode auth logout`. Antigravity has no CLI logout, so Baton removes only its two isolated token files and refuses a symlink or non-file at either path. `/logout` writes no billing mode and refuses while a turn or orchestration runs. A successful sign-out clears every stored native session for that provider across all threads and reports the count; other providers keep their sessions.
- `/auth <provider>` opens a two-row picker for that provider with the current mode marked. `/auth <provider> subscription` saves the mode and starts the sign-in; `/auth <provider> api` opens the same source picker. Completion lists all twelve choices. The CLI `baton auth <provider> subscription` starts the same sign-in when stdin and stdout are terminals; a script or pipe keeps the printed hint. `baton login <provider>` always runs the sign-in. Both CLI paths clear the Cursor browser suppressor.
- The completion list paints one cursor. On an untouched `/auth ` list, Enter opens the bare picker; after Up or Down, Enter completes the highlighted row instead of running the bare command.
- `/auth` and `/auth <provider>` stay readable while work is running, but a write refuses until it ends. `/auth <provider> <mode> extra` is a usage error rather than a silent partial write.
- `ProviderAuthFile` and `EffectiveProviderConfig` have a manual `Debug` that prints `api_key` and every `apiEnv` value as `[redacted]`. A key saved with a working OS keychain is written to the keychain and the config file carries only `apiKeyKeychain`; an unavailable keychain falls back to the inline `apiKey` with a notice. `BATON_DEBUG_KEYS` logs `<redacted secret field>` while a key field owns input.
- Paste fills the focused field up to its limit and clears the validation error without submitting. `baton secret check` reports the saved recipe and its readiness, so a Bedrock entry reads `ready (Amazon Bedrock)` instead of a missing key. `/profile` edits an endpoint stored in `apiEnv` for a saved gateway recipe, not only the shared base-URL field.
- When a provider has an active profile, `/auth` reads that profile's mode and key and writes the mode back to the same entry. The scoped header names the profile. `/profile` also opens the source picker on the selected row, so a recipe can be created for a named account without leaving the picker; see `profile.md`.

## Problem statement

The picker had twelve rows but a fixed nine-line box. Grok, OpenCode, and Antigravity were hidden, and the selection could move off-screen with no position indicator. The picker showed no key readiness, the usage text named only Claude and Codex, and the write path used the lenient config loader, so a malformed `config.json` could be replaced by an empty file.

## Goals and non-goals

Goals: one view that lists every provider and mode, names the key variable, turns subscription into the harness sign-in, turns API into a guided credential recipe, keeps an unavailable source explainable without losing the picker, and never overwrites a malformed config. The selected row must stay visible for all twelve choices. The route into the picker must honor both an explicit completion selection and the bare command, and it must not silently change the billing source while a turn or orchestration is live. The CLI and TUI must share the strict read-modify-write behavior and the same provider list.

Non-goals: cost estimation, MCP OAuth token keychain storage, or changing the harness-native environment variable outside the recipe. Named profiles are in scope for selection through `/profile`, not for creation or editing here; the recipe writes to the active entry.

## Proposed architecture

`auth_choices` yields the twelve `(provider, mode)` pairs from `PROVIDERS`. A subscription choice writes the mode with `set_provider_mode_for_profile` and then calls `start_login`, which queues either the harness command or the Antigravity ACP login for the event loop. An API choice opens `AuthSourcePicker`; `api_source_available` decides whether a row applies, `AuthValue` collects one field at a time, and `apply_api_source` validates the whole recipe before it writes `apiKey`, `apiBaseUrl`, `apiEnv`, `apiSource`, and the API mode in one strict save. `keychain::store_api_key` stores a new key in the OS keychain when available and returns either an account reference or the inline fallback. `provider_auth_env` emits the resolved key and endpoint first and applies `apiEnv` last, so a recipe wins a variable collision. `apply_auth_mode` refuses while a turn or orchestration is live; subscription then loads `config.json` with `load_config_file_strict`, writes the mode, and starts the login. The API path writes nothing until `apply_api_source` validates the recipe. The overlay height is `min(12 + 3, terminal height - transcript minimum - composer - notice - status)`, and `draw_auth_picker` windows that many rows around the selection. A terminal with room shows every choice; a short one scrolls with the selected row visible. The command and the picker Enter both call `apply_auth_mode`. A saved API recipe can be applied in one Enter through the `use saved credentials` row, which writes only the mode. The `/auth` handler rejects more than two arguments, and the composer completes the arrow-selected row before considering the bare command complete. The CLI `baton auth <provider> <mode>` uses the same strict loader, and its unknown-provider error names every built-in.

`/auth <provider>` opens the scoped picker and writes nothing until a row is chosen. Completion derives its choices from the same provider list, and the usage notice names every provider.

## Alternatives considered

- A fixed twelve-line box was rejected because short terminals would clip it. The picker fills the height the terminal actually has, so a tall terminal shows all twelve choices and a short one scrolls.
- Showing only providers with keys was rejected because the user needs to see what is missing and where it comes from.
- Writing the mode before the recipe validates was rejected because it leaves a harness in API mode with no credential.
- The lenient config loader was rejected because config may contain hand-edited keys. A parse error is reported and the file is left untouched.
- Sending the user out of the TUI to set a variable by hand was rejected because the variable name and the endpoint are easy to get wrong. The guided form stores the recipe in the active entry, masks the key on screen, and keeps the value out of notices.
- Applying billing changes to an already-running process was rejected because the turn already resolved its auth environment. The command asks the user to interrupt first and change it before the next turn.
- A single guard in the TUI command handler was rejected because the picker Enter bypassed it. The write helper carries the guard so command and picker share it.
- The CLI using the lenient loader was rejected because a malformed config would be replaced. Both surfaces use the strict loader.

## Verification paths

### Unit
```sh
cargo test --locked --workspace --lib auth
cargo test --locked -p baton-tui --lib slash_suggestions_paint_one_cursor
cargo test --locked --test harness auth_cli_keeps_a_malformed_config_and_names_every_provider
```

The tests prove that a tall terminal shows every provider and a short one scrolls with the selected row visible, only one row carries the selection cursor, a keyed API choice opens the saved-credentials row and applies the mode, a missing key opens the source picker with the variable name, a malformed config is refused without a write, and `/auth <provider>` opens the scoped picker with the current mode marked while leaving `config.json` byte-identical. `auth_api_recipe_writes_the_active_profile_entry` proves the recipe follows the thread pin or the global active profile, `auth_api_form_retries_a_rejected_final_field_with_the_corrected_value` proves a corrected retry replaces the rejected value, `paste_fills_an_auth_value_without_submitting` covers paste, `input_owns_secret_only_for_key_fields` covers the debug-log guard, `profile_picker_edits_a_saved_gateway_endpoint` covers the `apiEnv` endpoint editor, and `secret_check_reports_recipe_readiness` covers `baton secret check`; `auth_api_direct_form_stores_the_key_in_the_keychain`, `profile_edit_stores_and_clears_the_keychain_key`, `deleting_a_profile_removes_its_keychain_key`, `security_round_trips_a_secret_without_argv`, `secret_tool_round_trips_a_secret`, and `secret_check_reports_a_keychain_source_without_printing_the_value` cover the keychain path. `arrow_selected_auth_completion_completes_instead_of_running_bare_auth`, `slash_suggestions_paint_one_cursor`, and `auth_refuses_a_running_turn_and_extra_arguments` cover the completion route and guards. `auth_cli_keeps_a_malformed_config_and_names_every_provider` covers the CLI write and usage list. `a_profile_switch_moves_the_auth_write_target_and_survives_a_save` and `auth_cli_writes_the_active_profile_entry_and_reports_it` prove that an active profile receives the mode write while the default entry stays untouched.

### PTY
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence/auth-probe
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface auth --provider antigravity
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface login --provider codex
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface picker-auth --provider claude
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface picker-login --provider codex
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface picker-api --provider codex
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface cli-auth --provider cursor
uv run --no-project python .agents/skills/verify-baton/scripts/auth_login_probe.py \
  --binary target/debug/baton --surface cli-login --provider codex
uv run --no-project python .agents/skills/verify-baton/scripts/auth_api_probe.py \
  --binary target/debug/baton
uv run --no-project python scripts/logout_probe.py --binary target/debug/baton --provider codex --surface logout
uv run --no-project python scripts/logout_probe.py --binary target/debug/baton --provider antigravity --surface logout
uv run --no-project python scripts/logout_probe.py --binary target/debug/baton --provider grok --surface picker-logout
uv run --no-project python scripts/logout_probe.py --binary target/debug/baton --provider claude --surface cli-logout
```

`slash_probe.py` filters `/auth antigravity `, requires both billing choices and one cursor, then presses Down and Enter and requires the composer box itself to contain `/auth antigravity api`, with no bare picker opened. It clears the line, opens `/auth`, requires `billing mode | 1/12`, the keyed Codex row, `antigravity api` without scrolling, and the apply hint, wraps to `12/12`, opens `codex api` and requires the five source rows without a mode write, runs `/auth codex` and requires the scoped `codex billing` picker with an unchanged config, selects `grok api` without a key, and requires the source picker with the direct XAI row.

`auth_login_probe.py` seeds a fake harness on `PATH`, sets `NO_OPEN_BROWSER=1`, and drives one surface at a time. It records the variable the fake receives, so the Cursor runs prove the sign-in child sees it unset. With `--surface auth` it types `/auth <provider> subscription` and requires the login command or the Antigravity `authenticate` request, the finished notice, and the saved mode. With `--surface login` it types `/login <provider>` and requires the same command plus the finished notice, with no billing-mode write. The `picker-auth` and `picker-login` surfaces type the bare `/auth` or `/login`, move to that harness's subscription or sign-in row with the arrow keys, and press Enter, so the interactive menu path is proven, not only the typed command. The `picker-api` surface moves to that harness's API row and presses Enter, then requires the five-source submenu (`direct API key`, `Amazon Bedrock`, `Vercel AI Gateway`, `Azure OpenAI`, `third-party endpoint`) and proves no mode was written. Running the five surfaces across the six providers is the acceptance matrix (`codex login`, `claude auth login --claudeai`, `cursor-agent login`, `grok login --oauth`, `opencode auth login`, and the Antigravity ACP `oauth-personal` request). The CLI `auth` rows also require the billing notice, and the CLI `login` rows require no mode write. Each run writes its evidence under `auth-login-<timestamp>-<surface>-<provider>-<pid>` so a parallel matrix keeps one directory per run. `slash_probe.py` reads the visible rows and requires every login command and browser note, including OpenCode's provider picker and Antigravity's ACP path. `store_clears_every_provider_session_for_one_provider`, `logout_clears_every_stored_session_for_the_provider`, and `tests/logout_cli.rs` prove the session clear; `scripts/logout_probe.py` runs `/logout <provider>`, the bare `/logout` picker, and `baton logout <provider>` across the six providers. Five harnesses run a recorded fake logout command; Antigravity starts with two isolated token files and must have both removed, while a symlinked token is refused by the unit test. `auth_api_probe.py` walks the real source picker for a direct key, the Vercel gateway, Bedrock, Azure, and a third-party endpoint, then opens `/profile codex`, edits the `work` profile, chooses api, and completes the same picker for that row. It requires masked input and checks the stored `config.json`, including owner-only permissions, the profile target, and the absence of every raw key in the transcript.

## Risks and mitigations

- A key can be set in `config.json`, the harness config, or the environment. The picker reads the resolved value and names the configured source variable, so it does not guess where a missing key should live.
- Bedrock has no API key of its own. `api_credentials_present` treats the Bedrock recipe as configured, and the AWS credential chain decides whether the turn succeeds.
- A gateway can reject the harness's auth header even when the endpoint resolves. The recipe stores what the user confirmed; a failed turn names the harness error instead of hiding it.
- A live turn already resolved its auth environment. The write helper refuses until the turn and any orchestration end, so the banner and the child process cannot disagree. Read-only `/auth` queries still work.
- A profile switch is refused under the same guard. The switch applies to the next turn; a running turn keeps the credential it resolved.
- `load_config_file_strict` rejects malformed JSON. The picker stays open so the user can fix the file instead of losing its contents.
- `config.json` contains plaintext keys by design and is written with owner-only permissions (0600) after the directory is created with 0700. The picker and notices print only variable names and presence, never values. `ProviderAuthFile` and `EffectiveProviderConfig` redact the key and every `apiEnv` value in `Debug`; only serialization writes the real value.
