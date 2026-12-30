# Usage report

## Sub-features
- `/usage` opens a picker with eight choices: this thread or all threads, then totals or a day, model, or provider grouping.
- The totals report shows the turn count, input and output tokens, cache rate, and cost. A cost estimated from the cached LiteLLM rate table prints with a `~` prefix (`~$0.03`); a provider-reported cost prints without it (`$7.25`). The grouped report adds a total line.
- A turn with no provider-reported cost is priced from `BATON_HOME/usage-pricing.json`, a compact JSON-lines index of the resolved LiteLLM `model_prices_and_context_window.json` table with a 24-hour TTL. A missing or stale index refreshes in a short-lived child process (`baton usage-pricing-refresh`) at TUI and server startup from the LiteLLM URL (or `BATON_USAGE_PRICING_URL`), so the TUI never holds the table or a parse spike in its own heap, and a failed fetch keeps the stale index and records a 60-second backoff in `BATON_HOME/usage-pricing.failed`. Bare names prefer the model maker's price over a reseller, `alias_of` chains resolve after priced entries, and `<synthetic>` or bare family names (`opus`, `sonnet`, `haiku`, `fable`) stay unpriced.
- The report scrolls with Up, Down, PageUp, PageDown, Home, and End. Esc or q closes it.
- Days print newest first; model and provider keys print alphabetically.
- An empty history says `no usage yet` instead of opening an empty table.

## How to get to it (user POV)
Type `/usage`, choose a scope and grouping, then Enter.

## Proof
- `a_documented_argument_action_is_offered_once_it_applies` for the composer forms
- `usage_scope_completion_probe.py`, which types `/usage all ` and requires the completion row and the completed composer line to keep the `all` scope
- `usage_picker_offers_every_scope_and_grouping`
- `usage_report_groups_this_thread_by_model`
- `usage_report_handles_empty_history`
- `usage::tests::estimated_cost_prints_a_tilde_and_reported_cost_does_not`
- `usage_pricing::tests::price_turn_keeps_provider_reported_cost_and_prices_a_listed_model_from_the_cache` plus the 16 other `usage_pricing::tests` (cache savings, alias and reseller resolution, context tiers, speed rates, table equality)
- `usage_pricing_probe.py` (real TUI, fake Codex and fake Claude: `~$0.03` for a bare Codex model resolved through the first-party rate, no cost for an unlisted model, `$7.25` kept without a tilde for a provider-reported Claude cost, and a fresh home that fetches the document in the `usage-pricing-refresh` child and prices the turn from the written index)
- `usage-pricing-state-machine` gate (TTL guard, stale-on-failure, reported-over-estimate precedence; 6 mutants)
- `every_remaining_picker_paints_one_cursor`
- The slash sweep opens `/usage` and requires the picker.

## Gotchas
- The report is a snapshot taken when Enter is pressed. Reopen `/usage` after a turn to refresh.
- Group keys come from the recorded provider and model, not the thread's current selection. A model that was switched away from still appears in its historical rows.
- The composer completions after `/usage all ` used to insert a bare group, so picking "group all totals by day" ran the thread-scoped report instead. The insert now keeps the scope, and `a_documented_argument_action_is_offered_once_it_applies` plus the probe fail if it ever drops again.
- The CLI `baton usage --by ... --json` uses the same aggregation and adds schema version 1; both it and the thread list add `cost_estimated` (`true` when any summed row was priced from the table).
- `usage.cost_source` is stored with schema 43 (`provider_reported`, `model_priced`, or `unpriced`); rows written before schema 43 carry NULL and print as reported costs. `baton usage` never fetches the rate table, so an offline home keeps its last cached table and a first-ever offline turn stays unpriced.
- Baton records no per-request speed tier and has no per-model price override setting, so every estimate uses the model's standard rates; the table still parses priority, ultrafast, and context-tier prices because T3's format carries them.
