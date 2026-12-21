# Schedules

## Problem statement

A terminal user who wants a recurring prompt, such as a weekday test check, has to remember to start it. The host owns the store and the engine in the current architecture, so a schedule must be stored durably, fired by one owner, and recorded in the audit log.

## Goals and non-goals

Goals:

- Store a cron expression, a prompt, and a thread.
- Fire due schedules only from `baton serve`.
- Claim each due tick once, even if two schedulers see it.
- Write a `schedule.trigger` audit row before the turn starts.
- List and remove schedules from the CLI.

Non-goals:

- Adding or removing a schedule while a detached host owns the store. The TUI manages the store it owns, and a socket path is the next slice.
- Per-schedule enable flags beyond pause and resume.
- A DST policy beyond resolving a skipped wall time to the next matching minute.
- Notifications, retries, or a per-schedule concurrency limit.

## Sub-features

- `baton schedule add --thread <id> --cron "<minute hour day month weekday>" --prompt "<text>"` validates the expression, computes the next UTC occurrence, stores the row, and writes a `schedule.add` audit row.
- `baton schedule list [--json]` shows the id, next run, thread, expression, prompt preview, and enabled state.
- `baton schedule remove <id> [--json]` accepts a unique id prefix, deletes the row, and writes a `schedule.remove` audit row.
- `baton schedule pause <id> [--json]` accepts a unique id prefix, clears the enabled flag, and writes a `schedule.pause` audit row. A paused row never appears in the due query and cannot win a claim.
- `baton schedule resume <id> [--json]` parses the stored expression, recomputes the next occurrence on the host's local wall clock and stores it as a UTC instant, sets the enabled flag, and writes a `schedule.resume` audit row. A long pause therefore does not replay a missed tick.
- At the `baton serve` host terminal, `schedule add --thread <id> --cron "<expr>" --prompt "<text>"`, `schedule list`, `schedule pause <id>`, `schedule resume <id>`, and `schedule remove <id>` manage the live host's rows. A quoted prompt or cron may contain spaces. The host writes `schedule.add`, `schedule.pause`, `schedule.resume`, or `schedule.remove` with actor `host_terminal`.
- The expression supports `*`, a number, a list, a range, and a step in each of the five fields. Weekdays are 0 for Sunday through 6 for Saturday. Day-of-month and day-of-week use the traditional OR rule when both are restricted.
- `baton serve` checks due schedules every second. A due row is claimed with a compare-and-set on its `next_run_at`; only the winner fires.
- `/schedule` opens a TUI view of every row with its on or off state, id, next run, thread, expression, and prompt. `p` pauses or resumes the selected row, `d` removes it after a second press, and Enter opens its thread. `/schedule pause <id>`, `/schedule resume <id>`, and `/schedule remove <id>` act directly. Each real change writes an audit row as `tui`.
- `/schedule add [thread]` opens a three-field form: the thread, the cron, and the prompt. A full id or unique prefix in the command resolves into the thread field before the form opens, an unknown or ambiguous prefix is refused with a notice, and a blank field uses the active thread. Typing `/schedule add ` completes every thread by id and title. Tab cycles fields, Enter advances and then submits, and Esc cancels. An invalid expression, an empty prompt, or an unknown or ambiguous thread prefix shows an error in the form and changes nothing. A successful add inserts the row, writes `schedule.add` as `tui`, and opens the refreshed view; a failed audit deletes the row.
- A claimed run writes `schedule.trigger` with actor `scheduler`, confirmation `host_schedule`, the schedule id as the target, and the thread id. A failed audit write skips the run instead of starting an unaudited turn.
- A tick counts as missed when at least one later occurrence was also due before the host scanned. The default `schedule.missedRun` value `coalesce` fires one run and moves to the next future occurrence. `skip` advances with `skip_schedule_with_audit` and no run, commits the `schedule.skip` row in the same transaction, and leaves `last_run_at` unchanged. An on-time tick always fires under either policy. `/settings` writes the policy as `schedule_missed_run`.
- An invalid stored expression, or one whose next occurrence cannot be computed, moves the row forward one hour with `defer_schedule` instead of `claim_schedule`. The tick is consumed so the row cannot spin, but `last_run_at` stays empty because no run happened.
- The host posts the prompt into the thread through its project engine pool, using the thread's permission mode and prepending its active goal, then adds an unread `schedule` due notification with the expression. `/inbox` shows it until the thread is opened, which marks the notification read. The turn phase is the authoritative run state; the notification does not claim admission.
- An archived thread or a stored expression that no longer parses is skipped and logged. The claim has already advanced, so neither path hot-loops.

## Approach

`crates/baton-core/src/schedule.rs` parses and evaluates the five fields. `next_after` starts at the next minute and jumps by month, day, hour, or minute when a field does not match, with a five-year bound for impossible dates such as February 31.

`crates/baton-core/src/store.rs` adds the `schedules` table and the optimistic `claim_schedule` update. The claim sets `last_run_at` to the expected due time and `next_run_at` to the new run only when the stored due time still matches.

`crates/baton-core/src/serve.rs` runs `schedule_loop` on the host runtime. `fire_due_schedules_at` takes the clock so a test can pin a missed tick, and `due_tick_was_missed` compares the due time with the next occurrence after it. The policy comes from `config::missed_run_policy`, whose unknown values fall back to `coalesce`. The loop is aborted before the host engine stops. The `schedule-policy-state-machine` gate checks that a skip never runs, a coalesced tick fires once, an on-time tick fires, and the next run always moves forward.

## Alternatives considered

| Alternative | Decision | Reason |
|---|---|---|
| Add a cron crate | Rejected for the first slice | A five-field parser with `*`, lists, ranges, and steps is small and testable, and it keeps the dependency graph unchanged. |
| Fire schedules from the TUI | Rejected | The host is the single owner of turns and the engine pool. A TUI-fired schedule would stop when the TUI closes and would give a second owner. |
| A separate `run-due` command | Rejected | It would create a second scheduler owner. The host claim and the in-process tick keep one owner. |
| Claim by selecting and updating in two statements | Rejected | A compare-and-set on the due time is one statement and rejects a stale claim. |
| Skip the audit when it fails | Rejected | An unaudited turn defeats the "safe automation" goal. The run is skipped and logged. |
| Add live management over the socket in this slice | Deferred | It needs a new command scope and protocol path. The CLI is usable while no host or TUI owns the store. |

## Risks and mitigations

| Risk | Mitigation |
|---|---|
| Two schedulers fire the same due row | `claim_schedule` updates only when `next_run_at` still matches; the `schedule-claim-state-machine` gate rejects non-atomic and stale claims. |
| A claimed run never advances | The claim sets the next run in the same statement; the gate rejects a no-advance claim. |
| A bad stored expression hot-loops | The host advances the row by an hour and logs the parse error. |
| A missing or archived thread receives a turn | The host checks the thread before the audit and submit; an archived thread is skipped. |
| An unaudited turn starts | The trigger audit is written before the engine submit; a failed audit skips the run. |
| The schedule prompt loses the thread goal | The host prepends the active unpaused goal, matching the TUI submit path. |
| A schedule survives its thread | The row is keyed by thread id; a missing thread is logged and skipped. The next slice can add a foreign-key or cleanup path. |

## How to get to it (user POV)

Add a schedule before starting a host, or manage a running host from its terminal:

```sh
baton schedule add --thread <id> --cron "0 9 * * 1-5" --prompt "Check the failing tests"
baton schedule list --json
baton schedule pause <id>
baton schedule resume <id>
baton serve
# At the host terminal:
schedule add --thread <id> --cron "0 9 * * 1-5" --prompt "Check the failing tests"
schedule list
schedule pause <id>
schedule resume <id>
schedule remove <id>
baton audit list --json
```

The live integration test starts a host against a real SQLite store and a fake harness, with a due schedule, and waits for the `schedule.trigger` row and the advanced next run.

## Proof

- `schedule::tests::steps_run_within_the_hour`
- `schedule::tests::weekdays_skip_the_weekend`
- `schedule::tests::monthly_runs_roll_into_the_next_month`
- `schedule::tests::leap_day_is_found`
- `schedule::tests::an_impossible_date_reports_itself`
- `schedule::tests::lists_and_ranges_select_values`
- `schedule::tests::day_of_month_or_weekday_matches_the_traditional_rule`
- `schedule::tests::invalid_expressions_are_refused`
- `schedule::tests::next_after_in_uses_the_zone_wall_clock`, `schedule::tests::next_after_keeps_the_utc_wall_clock_for_utc_references`, and `schedule::tests::local_stamp_renders_local_time_and_passes_bad_values_through`
- The CLI probe: add `0 9 * * *` to a fresh home, read `next_run_at`, and require that it ends with `Z` and renders as 09:00 in the host's zone
- `store::tests::schedules_round_trip_and_claim_once`
- `store::tests::a_schedule_claim_requires_the_expected_due_time`
- `serve::tests::fire_due_schedules_submits_and_advances`
- `serve::tests::fire_due_schedules_skips_an_archived_thread`
- `serve::tests::fire_due_schedules_coalesces_a_long_outage_to_one_run`
- `serve::tests::fire_due_schedules_defers_an_invalid_expression_without_recording_a_run`
- `schedule_add_prefills_a_resolved_thread`, `schedule_add_refuses_an_unknown_thread`, and `schedule_add_completion_lists_threads`, plus the PTY probe that requires `no single thread matches` for an unknown reference
- `tests/schedule_cli.rs::schedule_add_list_remove_and_audit`
- `tests/schedule_cli.rs::schedule_add_refuses_an_invalid_expression`
- `tests/schedule_cli.rs::schedule_pause_and_resume_skip_due_runs`
- `store::tests::a_paused_schedule_leaves_the_due_query_until_it_resumes`
- `serve::tests::host_schedule_pause_and_resume`
- `tui::tests::schedule_command_opens_the_view_and_toggles_pause`
- `tui::tests::schedule_picker_removes_only_after_a_second_press`
- `tui::tests::schedule_command_without_rows_says_how_to_add_one`
- `tui::tests::schedule_add_form_creates_a_row_and_audits_it`
- `tui::tests::schedule_add_form_rejects_a_bad_expression_and_an_empty_prompt`
- `tui::tests::schedule_add_form_targets_another_thread_by_prefix`
- `tests/serve.rs::serve_stdin_schedule_commands_manage_the_live_host`
- `tests/serve.rs::serve_fires_a_due_schedule_and_audits_it`
- `serve::tests::host_tokens_keep_quoted_spaces`
- `serve::tests::host_schedule_add_list_remove`
- `schedule-claim-state-machine` gate

## Limits

- A host with stdin closed cannot use the host terminal commands. The socket and TUI management paths remain.
- The TUI add form accepts a thread id prefix rather than a picker.
- The cron wall clock is the host's local time. `next_after_in` resolves each matching minute in the zone, skips a wall time a clock change removed, and picks the earliest instant when a wall time repeats. The next run is stored as UTC and shown in local time in `/schedule`. A long outage coalesces to one run, not one per missed tick. There is no notification or retry policy.
