# Model catalog

## Sub-features
- `/model` merges three sources in order: the adapter's live listing, the last full listing Baton recorded for that harness, and the static known catalog.
- A live probe that returns fewer models than the recorded list does not replace it, so a degraded probe cannot shrink the picker.
- A failed, timed-out, or busy probe opens the picker with the recorded and known models and a notice that names the error and, when the file records one, the cache age.
- `/switch` sends the selected profile on `EngineCommand::ListModels`, so `load_provider_models` resolves that profile's config, cache, and cache tag before the thread pin changes.
- Codex `model/list` entries carry `supportedReasoningEfforts` (camelCase with `reasoningEffort`) or `supported_reasoning_levels` (snake_case with `effort`). `finish_catalog` keeps the per-model list in `ModelCatalog.efforts` and `ModelsLoaded.efforts`; the `/switch` effort step offers `default` plus that model's reported levels (Codex `persistent` appears when the model advertises it); a model that reported no levels falls back to the provider list.
- The recorded list is a private file under `~/.baton/model-cache/`, written atomically with an `updatedAt` timestamp and read only when it is a regular file at or below 64 KiB. A named profile gets its own file.
- The static Codex catalog opens on `gpt-6.3-astra` and keeps the role models (`gpt-6.2-sol`, `gpt-6.2-astra`) plus the older entries, so a degraded live probe cannot hide a model the picker already knew.
- An ACP session that advertises a model select receives an advertised pick through `session/set_config_option`. The response's `currentValue` is the model the agent kept; when it differs from the pick, the adapter emits a `ModelKept` event and a notice, and the TUI records the kept model on the thread so the next turn does not replay the declined pick. An agent-controlled default or a pick outside the advertised values stays on the `set_model` path.

## How to get to it (user POV)
Open `/model` or start `/switch` and choose a harness. `/switch` then asks for a profile, requests the live catalog for that profile, and uses the chosen model's reported levels for its effort step. The picker shows the merged list and the notice says whether the listing was live, cached, or both. A cached notice adds an age such as `(2h old)` when the cache file has a timestamp.

## Unit proof
```sh
cargo test --locked --lib -- model_cache merge_catalogs short_live_catalog failed_live_probe cache_age cached_catalog_notice
cargo test --locked --lib -- model_effort_choices model_efforts model_list_profile_override finish_catalog_keeps_the_reported_model_efforts
```

- `merge_catalogs_keeps_live_then_cached_then_known` proves the order and dedupe.
- `model_cache_round_trips_and_rejects_unsafe_files` proves trimming, control-character rejection, dedupe, the 64 KiB cap, and that a symlink is ignored.
- `model_cache_files_are_private` proves the directory is 0700 and the file is 0600.
- `a_model_the_agent_keeps_is_reported_instead_of_replayed` proves the config option path and the kept-model event; `a_model_the_agent_applies_is_not_reported_as_kept` proves an applied pick emits no event; `a_kept_model_updates_the_thread_and_store` proves the TUI records it.
- `acp_effort_probe.py` runs a keep mode: the fake ACP agent advertises two models and answers the model option with its own value, and the real TUI must show the declined-pick notice, the kept model in the composer, and a second turn whose model frame uses the kept model instead of replaying the pick (12/12 at `acp-effort-1797813995-95400`).
- `a_short_live_catalog_does_not_shrink_the_cache` proves a one-model probe keeps a newer recorded model that is not in the static catalog.
- `a_failed_live_probe_still_offers_the_cached_and_known_models` proves the error path still opens a usable picker.
- `cache_age_is_recorded_and_old_files_are_unknown` proves the timestamp is written and a legacy or malformed timestamp is not guessed.
- `a_cached_catalog_notice_names_its_age` proves the notice renders `(2h old)` from the event age.
- `model_effort_choices_follow_the_reported_model_levels` proves the default, reported-level, Codex `persistent`, duplicate, clear-value, and provider-fallback rules. `model_efforts_reads_camel_and_snake_levels_and_drops_invalid_entries` proves both Codex catalog schemas. `a_list_models_profile_override_reads_the_selected_profiles_cache` proves profile-scoped cache reads. `finish_catalog_keeps_the_reported_model_efforts` proves the live per-model map reaches the picker.

## Gotchas
- The cache is keyed by provider and safe profile name. A custom endpoint shares the provider/profile key until a separate endpoint key exists. The cache stores model ids only, so a cache-only fallback has no per-model efforts and the `/switch` effort step falls back to the provider list.
- The recorded list has no expiry. It is replaced only by a listing at least as long, so a provider that genuinely removes models keeps the removed ones until a full listing replaces the file. This is deliberate: a stale extra row is a smaller failure than a missing model.
- The file is read on `/model`, not at startup, so it never delays the first screen.
- Cache write failures are ignored; the picker still works from the live and static lists.
- Listing a harness can change that harness's own home. The Codex app-server seeds its built-in `.system` skills into `CODEX_HOME` on the first `model/list`, so a sweep that checks the exact `/skills` count must run it before opening the Codex model list.
