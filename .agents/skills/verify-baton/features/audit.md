# Audit log

`baton audit list [--limit N] [--json]` shows the append-only audit log, newest first. The default limit is 50 and the accepted range is 1 to 1000.

Each event carries:

- actor: `host_terminal` for the pairing command, `local_cli` for `grant renew`, `grant revoke`, orchestration start, normal settle, `baton runs settle`, and governed memory writes, `mcp_stdio` for an orchestration start request or MCP settlement, `tui` for TUI settlement, approval answers, question answers, git actions, settings writes, and the thread-worktree run, and `mcp_stdio` for MCP fork and queue clear
- environment: the installation id
- target: what changed, such as a grant id, run id, request UUID, thread id, provider request id, commit sha, or pull request number
- optional thread id
- action: `grant.mint`, `grant.renew`, `grant.revoke`, `turn.submit`, `approval.decide`, `question.answer`, `question.cancel`, `git.commit`, `git.push`, `git.pr`, `git.review`, `git.merge`, `settings.write`, `orchestration.start_request`, `orchestration.start`, `orchestration.settle`, `memory.add`, `memory.remove`, `memory.clear`, `queue.delete`, `queue.clear`, or `thread.fork`
- scope: `admin` for grants, MCP fork, and queue clear; `operate` for turn submission; `approve` for approval answers and question answers or cancellations; `git` for repository actions; `settings` for global settings and memory writes; `orchestrate` for run start; `admin` for run settlement
- confirmation: `host_terminal`, `local_cli`, `host_session`, or `stdio_spawner`
- payload digest: SHA-256 of the canonical JSON payload, without the secret
- result: `ok`, or `accepted` for an orchestration start request
- created time
- retention: `durable`

The `audit_events` table rejects UPDATE and DELETE with the `audit_events_append_only` trigger. `insert_grant_with_audit`, `renew_grant_row_with_audit`, `revoke_grant_row_with_audit`, `submit_turn_with_audit`, `clear_queued_messages_with_audit`, `delete_queued_message_with_audit`, `fork_thread_through_turn_with_audit`, `create_orchestration_run_owned_with_audit`, `finish_orchestration_run_with_audit`, and `settle_orchestration_run_with_audit` commit the mutation and its event in one transaction. The renewal event payload digests the grant id, the previous expiry, and the requested expiry. The turn event digests the thread id, provider, model, and queue-drain flag, so prompt text never reaches the log. The approval event digests the request id, kind, decision, and chosen label, and the summary text is deliberately excluded. The question event digests the request id, prompt count, and chosen option labels, counts free-text answers, and never commits their text. Git events digest identifiers such as the commit sha, branch, remote, pull request number, review action, and merge method. Settings events target the config key and digest the key and the new value. Orchestration start events target the run id and digest the coordinator provider, coordinator model, task count, and dirty-source flag. Normal completion settle events target the run id and digest the run id, status, task count, completed count, cancelled flag, needs-input flag, and needs-review flag. Explicit settle events from `baton runs settle` and MCP target the run id and digest the verdict and forced flag; the TUI path records the same verdict payload with `forced: false`. A start request targets a request UUID and digests the goal, cwd, max task count, plan path, timeout, and MCP server permission mode, with result `accepted`. Memory events target the memory id or scope and digest the project, scope, and text length, never the memory text. The fork event thread id is the new thread id; its payload digest covers the source, title, cutoff, and native flag.

## Proof

- `src/audit.rs` `payload_digest_ignores_object_key_order`, `event_carries_the_action_scope_and_retention`
- `src/store.rs` `a_version_five_store_gains_append_only_audit_events`, `a_version_six_store_gains_the_audit_target`, `audit_events_are_newest_first_and_append_only`, `a_grant_and_its_audit_event_commit_together`, `a_renewal_and_its_audit_event_commit_together`, `a_revoke_and_its_audit_event_commit_together`
- `src/grants.rs` `mint_records_a_host_terminal_audit_event`, `renew_extends_only_forward_and_keeps_the_credential_working`, `revoke_records_a_local_cli_audit_event`
- `src/runtime.rs` `runtime::tests::a_completed_turn_is_recorded` asserts one `turn.submit` row per accepted engine turn
- `src/tui/mod.rs` `approvals_stack_over_pickers_without_losing_them` asserts one row per answer with distinct digests, `an_approval_that_cannot_be_recorded_is_denied` proves the denial fallback, and `approval_decision_names_cover_every_choice` fixes the decision names
- `src/tui/mod.rs` `question_picker_answers_each_question_in_order` asserts one row per request, `question_payload_records_labels_and_never_custom_text` proves typed text stays out, and `a_question_that_cannot_be_recorded_sends_no_answers` proves the empty-answer fallback
- `src/tui/mod.rs` `git_action_rows_name_the_action_and_the_thread`, `a_commit_is_recorded_after_it_lands` on a real temporary repository, and `a_commit_that_cannot_be_recorded_still_lands_and_says_so`
- `src/tui/mod.rs` `settings_picker_writes_global_values_and_preserves_other_config` asserts both settings rows with their keys, and `a_setting_that_cannot_be_recorded_still_saves_and_says_so` proves the notice
- `src/store.rs` `a_run_and_its_audit_event_commit_together`, `a_normal_completion_and_its_settle_audit_commit_together`, `a_normal_completion_cannot_overwrite_an_operator_settlement`, and `a_settlement_and_its_audit_event_commit_together` prove transaction rollback, the normal settle payload digest, and the single-settle guard, and `src/orchestrate.rs` `dirty_source_snapshot_reaches_workers_without_entering_the_worker_commit` asserts the start and normal-settle rows on a real run
- `.agents/skills/verify-baton/scripts/mcp_orchestration_start_probe.py` proves the request, start, and normal-settle actions on one live run
- `tests/core.rs` `memory_writes_and_their_audit_events_commit_together` proves the add, remove, and clear transactions, and `tests/audit_cli.rs` `memory_writes_are_recorded_with_their_ids` drives the real binary and checks ids, scope, actor, and installation id
- `.agents/skills/verify-baton/scripts/approval_probe.py` drives the real TUI through a fake ACP approval and three questions, then asserts one `approval.decide` row and three `question.answer` rows with their actor, scope, and thread ids, plus a real installation id on the approval row
- `tests/audit_cli.rs::audit_list_reports_grant_events_and_respects_the_limit`
- `mcp::tests::messages_queue_and_diff_are_readable` and `mcp::tests::fork_creates_a_branch_through_a_completed_turn` for MCP audit rows
- `store::tests::a_turn_and_its_audit_event_commit_together`, `store::tests::a_queue_clear_and_its_audit_event_commit_together`, and `store::tests::a_fork_and_its_audit_event_commit_together`
- `local_docs/verification/audit-log-state-machine`: strictly increasing ids, a mutation only with an audit event, and a read cursor that never regresses
- `local_docs/verification/grant-renew-state-machine`: a renewal only from live, never shortening, exactly one event, and a refusal that writes none

## Not yet covered

Push, pull request, review, and merge rows share one helper but are exercised by the payload test rather than a live remote. Normal orchestration completion now writes its settle row with the terminal status. Follow-up and TUI `/worktree` run completion, abandonment, `baton default` and `baton auth` config writes, and hand-edited config files do not write audit rows yet. Settings writes from the CLI or a hand-edited config file are not audited. Approval and question rows are written by the TUI, so an answer that arrives without a TUI is not covered. A remote queue delete writes `queue.delete` with the grant as actor, the thread as target, and the stable queue id in the payload digest, in the same transaction as the row delete and idempotency claim. The engine records `unclaimed` as the environment when no installation id exists yet, which only happens on an unclaimed store. The MCP stdio server records its spawner as the confirming authority: `orchestrate` scope for a start request and `admin` scope for fork or queue clear. HTTP and remote scope enforcement remain outside this slice.
