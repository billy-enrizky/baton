# Goal lifecycle status

## Sub-features

- Local `/goal <objective>` sets an active goal, `/goal pause` pauses it, `/goal resume` makes it active again, and `/goal clear` removes it.
- Provider goal frames carry the full lifecycle into the same stored status:
  - ACP `session_info_update` `_meta.opencode/goal` parses `active`, `paused`, and `complete`; `null` clears it and an unknown status is ignored.
  - ACP `goal_updated` (Grok) maps `active`, the five paused causes (`user_paused`, `back_off_paused`, `no_progress_paused`, `infra_paused`, `doom_loop_paused`), `blocked`, `budget_limited`, `usage_limited`, `complete`, and `cleared`; an unknown status is ignored.
  - Codex `thread/goal/updated` maps `active`, `paused`, `blocked`, `usageLimited`, `budgetLimited`, and `complete`; `thread/goal/cleared` clears the goal.
- `goal_status` is stored in schema 39. The legacy `goal_paused` boolean remains true only for `paused`; reopening a schema 38 store backfills the status from that boolean, and the backfill also repairs a row left `active` with `goal_paused` set by an interrupted upgrade.
- One clock covers every state: active runs it, and paused, blocked, usage-limited, budget-limited, and complete freeze it. Moving between two frozen causes keeps the same freeze instant; resuming shifts the start past the frozen span; a new objective starts active.
- Only an active goal injects `[goal: <objective>]` into the next turn. Paused, blocked, limited, and complete goals stay out of TUI submits, follow-up answers, browser submits, queue drains, and schedule triggers.
- The TUI status bar shows `goal Ns`, `goal paused Ns`, `goal blocked Ns`, or `goal limited Ns`; a complete goal hides that badge while keeping the stored objective for clear or replace. `/status` names `paused`, `blocked`, `limited`, or `complete`, and `/goal` shows the same status in its current line.
- A provider goal frame applies to its own thread even when that tab is open in the background. The runtime forwarder persists every goal frame for every host (TUI, headless serve, `baton exec`); a Grok `goal_updated` queued between prompts survives the ACP drain. A complete goal stays stored so the composer chip can clear or replace it.
- `thread-goal`, `thread-config`, `threads`, `status --json`, `baton status`, and the extension carry `goal_status`. `thread-goal` accepts `expected_goal_status` as a precondition.
- The extension labels blocked and limited goals, offers Resume for paused, blocked, and usage-limited goals, offers only Clear or replace for budget-limited and complete goals, ticks the true clock only while active, and hides the banner for a complete goal.

## How to get to it (user POV)

Set a goal locally with `/goal ship the parser`, or run a provider that reports its goal lifecycle. Watch the status bar and `/status` as the provider pauses, blocks, limits, completes, resumes, or clears the goal. Open `/goal` to inspect the current status or clear it, and check the extension banner and Goal chip for the same state.

## Driving it with the PTY/CLI harness

```sh
cargo test --locked --lib provider_goal_statuses_freeze_the_clock_and_count_as_changes
cargo test --locked --lib an_interrupted_goal_status_upgrade_repairs_paused_rows_on_reopen
cargo test --locked --lib headless_engine_persists_a_provider_goal_status
cargo test --locked --lib baton_wait_reloads_the_goal_status_after_waiting
cargo test --locked --lib baton_send_wait_reloads_the_goal_status_after_waiting
cargo test --locked --test acp_adapter acp_grok_goal_updates_map_every_status
cargo test --locked --test codex_adapter codex_adapter_maps_goal_notifications
uv run python .agents/skills/verify-baton/scripts/goal_status_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

The probe registers a configured ACP agent, starts one turn, and drives it through active, blocked, budget-limited, usage-limited, paused, active, and complete goal frames. It proves the status-bar label, the sqlite status and frozen instants, the resume start shift and that resume keeps the active time accumulated before the freeze, the `/status` and `/goal` views, and the prompt prefix rules: a complete goal adds no prefix to turn two while an active provider goal adds `[goal: ship it]` to turn three. It writes evidence under `local_docs/verification/evidence/goal-status-<suffix>/`.

## Gotchas

- The provider status spellings differ: Grok uses `user_paused`, Codex uses `usageLimited` and `budgetLimited`, and OpenCode uses `paused` and `complete`. The host stores Baton spellings and keeps the legacy boolean only for `paused`.
- A completed goal is hidden from the TUI status bar and extension banner, not deleted. `/goal` and the Goal chip remain the path to clear or replace it.
- Frozen states move the clock into `goal_paused_at` even when `goal_paused` is false. Only `paused` sets the legacy boolean.
- The formal gate is `goal-status-state-machine`: 304,709 generated / 5,044 distinct states at depth 11, with fourteen caught mutants.
