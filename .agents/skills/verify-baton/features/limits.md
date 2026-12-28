# Rate limits

## What it proves

A harness that reports rate limits shows them, including before the first turn; a harness that does not says so.

- `/limits` asks the current harness for a live snapshot, then opens a scrollable report. The current harness comes first, then every other built-in harness.
- A Codex snapshot shows the plan or gateway name, when it was reported, the primary and secondary windows with used percent, window length, and reset time, any credit balance, any banked reset-credit count with the next expiry from available credits, and any USD or credit spend cap with its reached state. `/status` also names the banked reset-credit count.
- A sparse Codex rate-limit update that omits the reset-credit summary keeps the previous count and expiry for the same provider binding (profile and native Codex digest), merging with that binding's own saved row even when another binding is open. It never copies another binding's credits. A carried summary replaces the stored count, including an explicit zero count.
- A credit-only Codex reply (no quota fields) replaces the reset-credit summary and keeps the binding's prior quota evidence and quota report time, so stale quota never reads as fresh; it never records or clears a profile cooldown or a spend warning. A quota-bearing reply stamps its own report time and keeps an omitted credit summary.
- When the live copy is newer than the saved row, the merge combines the two before applying the incoming update, so a newer live snapshot that omits credits never discards the saved count; a tie still prefers live. A credit-only reply also syncs a matching live entry even while another profile is current, so a later reply cannot restore the stale copy; a quota reply leaves that open-thread retry snapshot alone.
- Stored rate-limit rows are keyed by `(provider, profile, codex_profile_digest)`, so saving one binding never evicts another. Deleting a profile removes its rows and renaming it moves them, so a recreated name starts empty. Startup resolves each provider binding once and labels a restored snapshot with the binding it validated. Schema-40 rows with no recorded profile are dropped on migration until the next live refresh.
- An Antigravity subscription snapshot shows each named Gemini and Claude/GPT window with used percent, window length, and reset time. API-key billing has no account quota.
- A harness that has no account-level read names where its usage lives. Claude Code and Grok direct the user to `/usage` inside the harness, Cursor points at its usage dashboard, and OpenCode points at `opencode stats` for local token and cost totals while stating that no account quota is exposed. Codex and Antigravity keep the refresh hint because they have a live read.
- The current harness with no snapshot starts with `no rate-limit data yet`. Another harness with no snapshot starts with `no rate-limit data from this harness`.
- When no harness has data, the report starts with `no rate-limit data yet`.
- While the read is in flight, the report ends with `refreshing rate limits from <harness>`. A failure names the harness and the reason instead of leaving the line pending.
- An older response never replaces the result of a newer `/limits` request.
- Pressing `/limits` again while the same harness read is in flight reopens the report without starting a second read.
- `/limits [provider]` refreshes that harness directly; `/limits` refreshes the thread's harness. An unknown provider or more than one argument prints `usage: /limits [provider]`.

## Proof

```sh
cargo test --locked --lib rate_limit
cargo test --locked --lib gateway_spend
cargo test --locked --lib limits_render_gateway_spend
cargo test --locked --lib antigravity_usage
cargo test --locked --lib limits_render_named_provider_windows
cargo test --locked --lib rate_limit_events_carry_named_windows
cargo test --locked --lib rate_limit_events_carry_gateway_spend
cargo test --locked --test acp_adapter antigravity_reads_limits_from_the_usage_command
cargo test --locked --lib limits_requests_a_live_read_and_renders_it
cargo test --locked --lib an_older_rate_limit_read_does_not_replace_a_newer_one
cargo test --locked --lib pressing_limits_again_does_not_start_a_second_read
cargo test --locked --lib a_failed_rate_limit_read_is_named_in_the_report
cargo test --locked --lib limits_reports_a_codex_snapshot
cargo test --locked --lib limits_report_names_banked_reset_credits
cargo test --locked --lib a_rate_limit_update_without_reset_credits_keeps_the_banked_count
cargo test --locked --lib a_rate_limit_update_for_another_profile_does_not_inherit_reset_credits
cargo test --locked --lib a_rate_limit_update_for_another_codex_profile_digest_does_not_inherit_reset_credits
cargo test --locked --lib a_limits_read_for_another_profile_does_not_inherit_reset_credits
cargo test --locked --lib a_background_rate_limit_update_for_another_profile_keeps_the_open_binding
cargo test --locked --lib a_reset_credit_only_snapshot_keeps_quota_evidence
cargo test --locked --lib a_reset_credit_only_snapshot_does_not_clear_a_profile_cooldown
cargo test --locked --lib a_background_sparse_update_keeps_its_saved_credits_without_a_live_entry
cargo test --locked --lib startup_labels_restored_limits_with_the_binding_it_validated
cargo test --locked --lib thread_rate_limit_binding_follows_the_global_active_profile
cargo test --locked --lib rate_limits_are_stored_per_profile_binding
cargo test --locked --lib a_credit_only_snapshot_keeps_saved_quota_evidence
cargo test --locked --lib a_quota_reply_reports_its_time_and_keeps_saved_reset_credits
cargo test --locked --lib a_tied_report_time_prefers_the_live_snapshot_for_missing_fields
cargo test --locked --lib a_stale_live_snapshot_does_not_override_a_newer_saved_row
cargo test --locked --lib a_version_40_store_migrates_rate_limits_to_binding_rows
cargo test --locked --lib a_provider_only_rate_limit_table_keeps_rows_with_a_profile
cargo test --locked --lib a_newer_live_snapshot_supplies_omitted_credits_from_the_saved_row
cargo test --locked --lib profile_delete_and_rename_move_rate_limit_rows
cargo test --locked --lib an_off_current_credit_only_reply_syncs_the_matching_live_entry
cargo test --locked --lib rate_limit_response_reads_banked_reset_credits
cargo test --locked --lib limits_names_every_harness_without_data
cargo test --locked --lib limits_names_the_in_harness_usage_command
cargo test --locked --lib limits_accepts_a_provider_argument
cargo test --locked --lib a_rate_limit_event_updates_the_limits_view
cargo test --locked --lib a_rate_limit_event_persists_for_the_next_session
cargo test --locked --lib rate_limits_round_trip_and_skip_invalid_rows
cargo test --locked --lib rate_limit_events_carry_the_snapshot
cargo test --locked --test codex_adapter codex_adapter_reads_rate_limits_without_a_turn
uv run --no-project python scripts/limits_probe.py --binary target/debug/baton
uv run --no-project python scripts/antigravity_limits_probe.py --binary target/debug/baton
uv run --no-project python scripts/limits_guidance_probe.py --binary target/debug/baton
```

The parser tests feed the Codex `account/rateLimits/updated` shape and the `account/rateLimits/read` response, including the per-limit `codex` snapshot, the default fallback, a missing secondary reset, a USD gateway cap, a reached cap, the default credit unit, an unlimited cap, and an empty payload, plus `rateLimitResetCredits` counts and available-credit expiries (a redeemed row never sets the expiry, an explicit zero summary clears the banked count without any other snapshot, and a missing or null summary stays absent). The TUI tests prove the `/limits` and `/status` reset-credit lines, preserving credits across sparse updates for the same binding, refusing to inherit them for another profile, native Codex digest, or background thread, a credit-only reply keeping quota evidence and the quota report time without touching a profile cooldown, a background sparse update merging with its own saved row, startup labeling a restored snapshot with the binding it validated, restoring a stored snapshot only for the profile and native Codex digest that saved it, and clearing the banked count in memory and in the store after an explicit zero summary. The store tests prove one row per binding, the receiving binding's saved row supplying omitted fields even when another binding is open, the newer of live and saved winning (a tie prefers live), a newer live snapshot that omits credits still keeping the saved count, a quota reply stamping its own time, profile delete clearing its rows and rename moving them without touching another profile, schema-40 migration dropping unattributed rows, and a provider-only schema-41 table keeping rows with a recorded profile. The TUI test also proves an off-current credit-only reply syncs the matching live entry so a later quota reply keeps the merged count. `reset-credits-state-machine` runs `BatonResetCredits`, `BatonResetCreditTime`, `BatonResetCreditRestore`, `BatonResetCreditProfiles`, and `BatonResetCreditMerge`: the first models omitted and carried summaries, credit-only replies, bindings, and the available-only expiry rule and catches `OmittedUpdateNeverClears`, `NoCrossBindingLeak`, `ExpiryMatchesAvailable`, `CreditOnlyErasesQuota`, and `CreditOnlyIgnored`; the second models the report-time rule and catches `CreditOnlyBumpsTime`; the third models per-binding save, sparse merge from the receiving row, and restore matching and catches `SingleWriteSlot`, `MergeFromOpenBinding`, `RestoreAnyBinding`, `NeverRestore`, and `RelabelAfterRestore`; the fourth models profile delete and rename and catches `KeepDeletedRow`, `RenameDropsRow`, and `RenameLeavesOld`; the fifth models the saved/live/incoming merge and catches `DiscardSaved`, `NoLiveSync`, `PreferSavedOnTie`, and `StaleLiveWins`. The Antigravity parser maps grouped buckets, ignores the Unix epoch reset, rejects an old CLI with the update message, and returns no quota in API-key mode. `antigravity-usage-credential-state-machine` checks that preparation never leaves a stale usage token, a current token always has an account source, and the command runs only with a source; three mutants are caught. The adapter test proves Antigravity invokes `agy usage` without starting ACP. The engine test proves the request reaches the adapter and returns a `RateLimitsLoaded` event. The TUI tests prove the live request, the in-flight line, a delivered snapshot, named windows, a named failure, and stale-response rejection. The Codex PTY probe drives six `/limits` requests against a fake app-server, switching between the `work` and `personal` profiles in the real TUI. It requires the gateway spend line to change with each full snapshot, `2 reset credits banked` in the first two screens, a credit-only reply on the third screen to keep the 34 percent quota and spend line while replacing the count with `1 reset credit banked`, the `personal` snapshot to show 77 percent and `5 reset credits banked`, the credit-only reply for `work` after switching back to keep `work`'s 34 percent quota and spend line without inheriting `personal`'s 77 percent or credits, and an explicit zero summary on the sixth screen to clear the banked line; it also reads `baton.sqlite` after quit and checks the raw row count is exactly two with no duplicate profile before requiring the `work` and `personal` rows to hold their own final counts. The Antigravity PTY probe drives two `/limits` requests against a fake `agy usage` command and requires the second grouped snapshot to replace the first. The guidance PTY probe opens `/limits` on a Grok thread and requires the Grok `/usage` line and the Claude Code `/usage` line, so a harness with no live read is not told to refresh forever. The store test proves the row round-trips, a newer snapshot replaces it, and invalid or unknown rows are skipped. The stream test proves the JSON event shape for `--stream-json`.

## Gotchas

- The snapshot is stored in `provider_rate_limits` and hydrated at startup, so it survives a restart. `/limits` also reads the current Codex snapshot on demand, so the first view no longer waits for a turn.
- The live read is refused for an API-key account that is not signed in to a Codex account. The report names the app-server reason instead of showing a blank or estimated window.
- Antigravity copies the isolated OAuth token into `<profile>/usage-home/.gemini/antigravity-cli/antigravity-oauth-token` before each read, so a changed sign-in cannot show the previous account. A missing token asks the user to sign in.
- Reset times are Unix seconds from the provider, formatted in local time.
- Banked reset credits are displayed and preserved across sparse updates, but Baton does not redeem them yet. Codex exposes `account/rateLimitResetCredit/consume`; T3 Code and Orca both have the redemption flow. The earliest expiry comes only from rows whose status is `available` (a redeemed row is ignored).
- Codex and Antigravity report these windows to Baton. Other harnesses say so rather than estimating. Grok's CLI rejects `grok usage` with a message to run `/usage` inside Grok, so Baton repeats that path instead of inventing a window. Antigravity needs 1.5.22 or newer and an OAuth subscription login.
