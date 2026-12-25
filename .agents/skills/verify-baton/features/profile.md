# Provider profiles

## Sub-features
- A named profile is an alternate provider entry under `profiles.<provider>.<name>` in `~/.baton/config.json`. `activeProfiles.<provider>` selects it; the provider entry stays the default.
- `/profile` opens a provider picker with `default` or the active profile beside every harness. Enter opens that harness's scoped picker.
- `/profile <provider>` opens the scoped picker directly. Rows are `default` first, then every safe profile name in stable order, with the effective mode, key variable, and custom endpoint in the row detail.
- `/switch` includes the profile step for the chosen harness: harness, then `default` or a named profile, then a model from that profile's live catalog, then an effort from that model's reported levels. `/switch <provider>` opens the profile step directly. Cooling and signed-out rows are labeled, a cooling profile is refused in place, and Left steps back while Esc cancels without changing the thread.
- The `/switch` profile step sends the chosen profile with the model request, so the live catalog and its cache belong to that profile rather than the thread's current binding. The final step commits provider, model, profile pin, effort, and single mode in one `store::apply_thread_switch` transaction.
- `/profile <provider> <name>` switches without a picker. `/profile <provider> default` clears the selection.
- The current row carries `●`, only the selected row carries `❯`, and the header shows the position and the total.
- Completion after `/profile ` offers every harness. Completion after `/profile <provider> ` offers every named profile, plus `default` only while a named profile is active.
- The banner, `/status`, `baton auth`, and `baton secret check` name the active profile. `/auth` and `baton auth` read the active entry and write the mode back to it.
- A profile switch is refused while a turn or orchestration runs. A switch applies to the next turn. A persistent Codex or ACP runtime restarts when the effective key or endpoint changes, so the new profile cannot reuse a connection opened with the old credential.
- A native session records the profile that opened it. A turn with a different profile clears that session and starts a new one with a full handoff. `/profile` leaves the old session row as a stale binding marker; the next turn (including a retry) clears it and starts a new one with a full handoff. `baton resume`, a native fork, and a native rewind refuse a session from another profile.
- Each thread pins its provider profile in `thread_profiles` at its first turn. The pin wins over `activeProfiles`, so changing the global profile affects new threads while an existing thread keeps its account. `/profile` rewrites the current thread's pin and the global choice. A pin to a deleted profile repairs to the provider entry. A thread with no pin but an existing session adopts that session's profile instead of clearing it. A fork copies the source thread's pins.
- `defaultModels` supports a `<provider>/<profile>` key. The profile key wins over the provider key, and a blank profile value falls back to the provider default.
- `baton threads` and `baton threads --json` show the effective profile and use that profile's default model. The thread list matches the turn, banner, and status surfaces.
- In the scoped profile picker, `n` clones the selected row (including `default`) into a new profile after a name prompt. The name must be safe and unused; `default` is reserved. The new profile is not activated or pinned.
- Also in the scoped picker, `r` opens a rename prompt prefilled with the selected name. `default` is refused because it names the provider entry. A rename moves the config entry, the global choice, the `<provider>/<profile>` `defaultModels` entry, every matching thread pin, every native session opened under that profile, and the profile model cache.
- `e` opens the field editor for the selected row, including `default`. It lists key variable, api key, endpoint, and mode, plus a Codex-only `codex profile` field (`codex-profile.md`). Enter on a text field opens a prompt prefilled with the current value; Enter on mode opens a subscription or api choice that starts on the configured mode. The key variable must be a POSIX shell name or empty to clear the override. The inline key is masked and never printed. The endpoint must be an absolute http or https URL, and the row is read-only for a harness without a custom endpoint. The mode choice writes the selected entry for subscription. Choosing api opens the same guided source picker `/auth` uses, scoped to the selected row, so the profile gets the key, endpoint, and source without leaving the picker. The direct `set_profile_mode` path remains the backstop and refuses api unless the entry, the environment, or the harness config supplies a key and, for an endpoint recipe, an endpoint. Save writes the selected entry, keeps every other field, invalidates the banner cache, and is refused while a turn, orchestration, or background run is active.
- `d` asks for confirmation before deleting the selected named profile. Deletion removes the profile from the config, clears the global choice when it pointed there, moves every matching thread pin to the provider entry, detaches native sessions opened under that profile (`profile = ''`, a stale binding marker), removes that profile's model cache, and drops its `<provider>/<profile>` `defaultModels` entry.
- An unsafe or missing active name resolves the provider entry, so a hand-edited config still allows a turn.
- The live model cache is keyed by provider and profile, so a gateway profile cannot show the default account's list.

## Problem statement

A user with two accounts or two gateways had to edit `~/.baton/config.json` and restart Baton to change which key a harness read. The file had one `ProviderAuthFile` per provider and no name space, so a work key and a personal key could not coexist, and `/auth` could only flip the one entry.

## Goals and non-goals

Goals: store alternate auth entries by name, create and delete one per provider without editing JSON, select one per provider, name the selected entry in every surface that describes billing, keep `/auth` writes honest when a profile is active, and refuse unsafe names before they reach the file system. A malformed config stays untouched. A profile never changes the harness-native environment variable contract.

A profile switch on the current thread invalidates its native session and makes the next turn preview the handoff, because the account is a new egress target. Non-goals: MCP OAuth keychain storage; provider login. A profile starts from a clone of an existing entry, an edit, a rename, or a hand-authored `config.json` entry.

## Config shape

```json
{
  "codex": { "mode": "subscription" },
  "activeProfiles": { "codex": "work" },
  "profiles": {
    "codex": {
      "work": { "mode": "api", "api_key_env": "WORK_OPENAI_KEY" }
    }
  }
}
```

`profiles` and `activeProfiles` are omitted from a write when empty. Profile names use ASCII letters, digits, `_`, and `-`, and start with a letter or digit. `default` is reserved for the provider entry, so a profile cannot use that name. `apiKeyEnv` and `apiBaseUrl` keep their camel-case aliases, and serialization keeps the existing `api_key_env` spelling for that field.

A profile entry is complete on its own. It does not inherit a missing field from the provider entry; a missing mode falls through to the harness config and the ambient key exactly as a default entry does.

## Proposed architecture

`config::active_profile_entry` returns the `(name, entry)` pair only when the name is safe and present. `resolve_provider_config_with_source` uses that entry ahead of the provider entry and records the name in `EffectiveProviderConfig.profile`. `profile_names` filters the picker list. `set_active_profile` validates and writes the name, or removes it for `default`. `remove_profile` removes one named entry, prunes an empty provider map, and clears `activeProfiles` when it pointed at that name. `provider_auth_entry_mut` and `set_provider_mode` make `/auth` and `baton auth` write the entry the resolver will read.

The TUI has two picker overlays and five action overlays. `ProfileProviderPicker` chooses a harness; `ProfilePicker` chooses `default` or a named profile. `ProfileName` receives a clone name, `ProfileRename` receives a new name for the selected profile, and `ProfileDeleteConfirm` requires `y` before deletion. `ProfileEdit` selects one of the provider's fields (`KeyVariable`, `ApiKey`, `Endpoint`, `Mode`, plus `CodexProfile` for Codex), `ProfileModePicker` offers the two billing modes, and `ProfileEditValue` receives a text value. `config::scoped_auth_entry` and `scoped_auth_entry_mut` address the provider entry or a named profile, and `normalize_key_variable`, `normalize_inline_api_key`, and `normalize_custom_endpoint` validate the three fields before a write. `profile_field_value` prefills the prompt, and `profile_field_detail` renders only `set` or `not set` for an inline key. `apply_profile` owns the running guard, the strict config load, the write, and the banner-cache invalidation. `edit_profile_field` owns the same guard and strict load for a field save. `rename_profile_action` owns the strict load, `rename_profile`, the store move, the config write, and the rollback if the write fails. `delete_profile` owns the running guard plus the strict load, `remove_profile`, the store cleanup, and the cache removal. The command handler and picker Enter both call `apply_profile`, so neither route bypasses the guard.

`store::clear_profile_references` performs the pin and session cleanup in one write transaction. Every pin for that provider and profile becomes the provider-entry marker, every native session for that provider and profile is detached to `profile = ''` (a stale binding marker), and the profile's cooldowns and sign-outs are deleted. `store::rename_profile_references` checks that the new name has no pin, session, cooldown, or sign-out references, then moves every matching row in one transaction. `models::remove_cached_catalog_for` removes only a safe named profile's cache file, and `models::rename_cached_catalog_for` moves only a safe named profile's cache file. An unsafe name can never target the provider cache.

`models::model_cache_path_for` appends the safe profile name to the provider file name, and the runtime passes `EffectiveProviderConfig.profile` to the cache read and write. `store::apply_thread_switch` writes the thread's provider, model, explicit-model bit, effort, single mode, and `thread_profiles` pin in one immediate transaction, so a failed pin write rolls the thread row back. `open_switch_profile_picker`, `open_switch_model_picker`, `open_switch_effort_picker`, and `perform_switch_selection` own the `/switch` flow, and `SwitchFlow` clears on every back-out or cancel.

## Alternatives considered

- A flat picker of every provider and profile was rejected because a provider picker then a profile list is the submenu the command promises.
- Keying auth by `provider/name` inside the existing provider map was rejected because the provider map is flattened at the top level and a slash could collide with a future provider name.
- Inheriting missing profile fields from the default entry was rejected because the result is ambiguous: a profile with only a key would silently keep the default subscription mode and ignore that key.
- Writing an empty `activeProfiles` entry for `default` was rejected because a missing name already means default and an empty name is unsafe.
- Failing resolution when the active name is missing was rejected because a hand-edited config would block every turn; the picker and the fallback should recover.
- Applying a profile change to a running turn was rejected because the turn already resolved its environment.
- Per-thread profiles in this slice were rejected because the schema change touches every resolver call site; the ledger records that remainder.

## Verification paths

### Unit
```sh
cargo test --locked --lib profile
cargo test --locked --lib remove_profile
cargo test --locked --lib rename_profile
cargo test --locked --lib scoped_auth_entry
cargo test --locked --lib key_variable_inline_key_and_endpoint_normalizers_reject_bad_values
cargo test --locked --lib remove_cached_catalog_for
cargo test --locked --lib rename_cached_catalog_for
cargo test --locked --lib a_profile_switch_moves_the_auth_write_target_and_survives_a_save
cargo test --locked --lib model_cache_separates_named_profiles
cargo test --locked --test core deleting_a_profile_clears_only_its_pins_and_sessions
cargo test --locked --test core renaming_a_profile_moves_only_its_pins_and_sessions
cargo test --locked --test harness auth_cli_writes_the_active_profile_entry_and_reports_it
cargo test --locked --lib profile_picker_can_edit_a_key_and_endpoint
cargo test --locked --lib profile_picker_can_edit_a_profile_mode
cargo test --locked --lib profile_edit_targets_the_provider_entry_and_refuses_bad_values
cargo test --locked --lib switch_flow
cargo test --locked --lib apply_thread_switch
```

`an_active_profile_supplies_the_effective_provider_entry` proves the profile mode, key, variable, and name win. `a_missing_or_unsafe_active_profile_falls_back_to_the_provider_entry` covers a missing name, a traversal name, and an empty name. `a_profile_switch_moves_the_auth_write_target_and_survives_a_save` proves a mode write lands on the active entry and survives a save. `set_active_profile_requires_a_defined_safe_profile` covers the write guards. The TUI tests cover the picker rows, one cursor, Enter switching, status and banner naming, direct selection, clearing, unsafe and unknown refusals, the running guard, and completion. `model_cache_separates_named_profiles` proves the cache file split and the unsafe-name fallback. `auth_cli_writes_the_active_profile_entry_and_reports_it` proves the CLI write and the `[profile work]` report. `a_changed_auth_signature_restarts_the_acp_runtime` and `a_changed_auth_signature_restarts_the_codex_runtime` prove a stable signature reuses its runtime and a changed key respawns it. `store_provider_sessions_record_and_clear_the_profile`, `a_session_from_another_profile_is_not_resumed`, `switching_the_profile_keeps_the_native_session_as_a_stale_marker`, and `a_native_session_requires_the_active_profile` prove the session identity, the automatic clear and handoff, the `/profile` stale-marker invalidation, and the native-operation guard. `a_pinned_profile_overrides_the_global_choice`, `store_pins_a_thread_profile_per_provider`, `a_thread_keeps_its_profile_after_the_global_switch`, `a_legacy_session_profile_is_adopted_and_pinned`, and `a_thread_pinned_to_default_marks_the_default_row` prove the explicit pin, the per-provider table, the global-switch isolation, the legacy adoption, and the default-pin display. `a_profile_model_overrides_the_provider_default` proves the profile model key and the blank fallback. `threads_json_reports_pinned` proves the thread list carries the effective profile and its model. `profile_picker_can_clone_a_profile_by_name` and `profile_name_refuses_duplicates_and_unsafe_names` prove the clone flow, the copied entry, the unused-name check, the reserved name, and Escape back to the picker. `remove_profile_clears_the_active_choice_and_prunes_the_provider` proves the config removal, active-choice clear, provider-map pruning, missing and reserved refusals. `rename_profile_moves_the_entry_active_choice_and_default_model` proves the config move, active-choice move, default-model move, and duplicate, same-name, unsafe, reserved, and missing refusals. `remove_cached_catalog_for_deletes_only_a_safe_named_profile` proves cache removal, preserving other profiles and the provider cache, and ignoring an unsafe name. `rename_cached_catalog_for_moves_only_a_safe_named_profile` proves cache movement, stale destination replacement, and the unsafe and missing no-ops. `deleting_a_profile_clears_only_its_pins_and_sessions` proves the transactional pin cleanup and session detach, provider and profile isolation, idempotence, and the empty-name refusal. `renaming_a_profile_moves_only_its_pins_and_sessions` proves the transactional move, provider and profile isolation, the new-name conflict refusal, and the invalid-name refusals. `profile_picker_can_delete_a_profile_after_confirmation` proves the default refusal, the confirmation cancel and accept paths, the notice counts, the config and store cleanup, the cache removal, and the foreground and background running guard. `profile_picker_can_rename_a_profile` proves the prefilled prompt, ctrl+u reset, config, store, and cache moves, the default, duplicate, unsafe, and foreground and background running refusals, and the restored picker row. `scoped_auth_entry_targets_the_provider_entry_and_named_profiles` proves the provider and profile targets and the created default entry. `key_variable_inline_key_and_endpoint_normalizers_reject_bad_values` proves the trims, empty clears, variable shape, key whitespace rejection, URL scheme, and missing-host errors. `profile_picker_can_edit_a_key_and_endpoint` proves the field menu, masked inline key prompt, key and endpoint saves, ctrl+u clear, preserved fields, and notices. `profile_picker_can_edit_a_profile_mode` proves the mode row render, the current mode choice, the source-picker route for api, the subscription save, the running guard, and the provider-entry target. `profile_mode_api_opens_the_source_picker_for_that_profile` proves the recipe lands on the selected profile and leaves the provider entry alone. `profile_api_mode_requires_a_ready_recipe` proves the direct backstop names a missing endpoint. `profile_edit_targets_the_provider_entry_and_refuses_bad_values` proves the default target, invalid values, unsupported endpoint row, foreground and background running guard, missing profile, and that the inline key never appears in a row detail. `switch_flow_walks_harness_profile_model_and_effort`, `switch_flow_refuses_a_cooling_profile`, `switch_flow_back_and_escape_leave_the_thread_unchanged`, `switch_flow_falls_back_to_provider_efforts_and_skips_effortless_harnesses`, `switch_flow_escape_cancels_and_does_not_leak_into_model_picker`, and `switch_profile_and_effort_pickers_fit_a_narrow_terminal` prove the four-step flow, cooling refusal, provider fallback, back-out cleanup, `/model` isolation, and narrow rendering. `apply_thread_switch_writes_the_thread_and_profile_pin_together` and `apply_thread_switch_rolls_back_when_the_pin_write_fails` prove the single-transaction commit and rollback.

### PTY
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence/profile-probe
```

`switch_profile_probe.py` drives the real TUI with a profile-aware fake Codex app server and proves the `/switch` harness, profile, profile-scoped live model, model-scoped effort, cooling refusal, atomic commit, next-turn profile flags, default-profile back-switch, cancel/back-out, and `/model` label isolation.

The probe's mode step selects api and requires the source picker scoped to the selected row. The probe requires the `/profile ` completion to offer `/profile codex work` and one cursor, opens `/profile codex` with `default` and `work` rows and the `PROBE_PROFILE_KEY` detail, selects `work`, presses `e`, and requires the key variable, api key, and endpoint rows. It opens the api key prompt and requires masking without the key text. It changes the key variable with ctrl+u, requires the notice and the persisted value, and requires the inline key to stay. It opens the mode row, requires the subscription and api choices with the current api mode marked, selects subscription, and requires the notice, the persisted mode, and both key fields to stay. It opens `/profile grok`, sets an endpoint from the field editor, and requires the notice and the persisted `apiBaseUrl`. It then presses Enter on the codex picker, requires the `codex profile set to work` notice and the persisted `activeProfiles.codex`, switches the thread to Codex, requires the banner to name `profile: work`, requires `/status` to name it, and clears it with `/profile codex default`. It then opens the picker again, selects `work`, presses `r`, clears the name with ctrl+u, types `office`, and requires the `codex profile work renamed to office` notice and the moved config entry. It presses `d`, requires the `office` confirmation, presses `y`, requires the `codex profile office deleted` notice, and requires the profile map to be gone.

## Risks and mitigations

- A profile can point at a different account. The switch is refused while work runs and the docs say it applies to the next turn, so a live child process keeps the credential it started with.
- A native session belongs to the account that opened it. The session row stores the profile, `/profile` leaves the row stale on a change, and the turn path treats a mismatched row as absent (without deleting it) so a fresh native session starts with a handoff; resume, fork, and rewind refuse the stale row. The cost is a new native session and a transcript handoff after a profile switch. A profile edited in place keeps its name and therefore keeps its Baton-profile session, except that changing or clearing its `codexProfile` binding makes the native Codex session stale (see `codex-profile.md`). Deleting a profile detaches every native session opened under it, so no later turn can adopt the removed account.
- A profile can point at a different gateway. The model cache is split by profile; `defaultModels` accepts a `<provider>/<profile>` key that wins for that profile (see `codex-profile.md` for the Codex native binding).
- The config file contains plaintext keys by design and keeps the 0600 file and 0700 directory. Picker rows print the variable name, never the key.
- A hand-edited name can contain control characters. `profile_names` filters unsafe names from the picker and resolution ignores them, so the TUI never paints them.
- Deleting a profile is destructive. The picker requires `y`, refuses while a foreground or background turn runs, and never deletes the provider entry. The config write happens before the store cleanup; if the write fails, pins, sessions, cooldowns, and sign-outs stay untouched, and retrying the deletion is safe.
- A rename refuses while a foreground or background turn runs and never renames the provider entry. The store moves first, then the config write. If the write fails, `rename_profile_action` moves the store references back and reports whether the rollback succeeded. A cache move failure is reported as a warning after the config and store moves succeed.
- An edited key or endpoint is a credential change. The editor is refused while a foreground or background turn runs, masks the inline key, never prints it, and writes the entry with the same atomic 0600 save as every other config change. A profile edited in place keeps its name and its native session, so an endpoint change can leave a session opened against the old gateway; if the next turn cannot resume, clear the session.
