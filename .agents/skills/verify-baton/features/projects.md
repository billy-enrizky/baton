# Recent projects

## Sub-features
- `baton projects [--json] [--limit N]` lists distinct projects across the local store.
- `baton project add <path>` canonicalizes a directory and registers its repository identity root. Re-adding a project keeps its `added_at` and moves `last_opened_at`. A missing path, a file, or an unresolvable path fails.
- `baton.json` at the project root can carry `worktree.setup`, an ordered array of at most 20 commands, each at most 4096 characters. Unknown top-level sections are ignored so `sharedDirectories` and future sections share the file. The file and the `worktree` section must be regular JSON; a symlinked file, a file over 64 KiB, an empty list, or a blank command is refused.
- `baton project trust <path>` reads the config from the identity root, records the SHA-256 of the exact bytes, prints the commands, and writes a `project.trust` audit row in the same transaction. Editing the config makes the old digest stale.
- A paired client whose grant lacks the `trust` scope runs `baton attach --url <url> --request-trust <path>`. The host `trust-request` command needs the `operate` scope and the grant's project allowlist, reads the config digest, and queues a pending `trust_requests` row bound to it; a repeat from the same grant returns the pending row, and a request never writes a trust row. `/trust` lists the queue with the project, digest, requesting label or grant, and time; Enter opens the exact setup, teardown, and turn commands with Enter to approve and `d` to deny, and `d` in the list denies directly. An approval re-reads the same digest, marks the queue row, and writes `project.trust` with actor `tui`; a changed or missing config refuses approval until the person denies and the client queues a fresh request. A waiting request is named at TUI startup with a `/trust` hint, and a request that arrives while the TUI is open sets the same notice within five seconds; the poll is throttled to one query every five seconds and never overwrites the picker or confirm overlay.
- `baton project setup <path> [--yes] [--json]` requires the stored digest to match the current file, prints the commands, and asks for `y` on an interactive terminal. A non-terminal run, and `--json`, require `--yes`. Commands run sequentially from the project root with the user's shell and environment, a 300-second limit per command, and the normal 64 KiB output cap. The first nonzero exit stops the run. A `project.setup` audit row records the config digest, status, and each exit code, never the command text or output. Setup is not sandboxed.
- `baton project remove <path>` removes a registration by its canonical root. It accepts a path that no longer exists as an exact absolute root and reports `removed: false` when nothing matched. Threads keep their stored project root, so a project with threads remains listed after its registration is removed.
- Registered projects appear in the list with zero threads and no latest thread. The picker reports that the project has no thread yet and how to start one, and Enter does not switch the current thread.
- Projects are grouped by `worktree::project_identity_root`, so every worktree of one repository shares one row and the main checkout's root is the path shown.
- Each thread stores its project root at creation in `threads.project_root`. A removed linked worktree keeps its repository project instead of becoming a phantom project at the deleted path. Threads written before schema version 12 backfill once from their working directory; a missing directory stays unknown.
- The store returns threads newest first, so the first thread of a project supplies its latest activity, its latest thread id, and the thread Enter opens.
- A thread moved with `/move` or `baton move` stores the new directory's repository identity root as its project root, so its project row follows the thread.
- The default limit is 20 projects and the accepted range is 1 to 200. A project already in the list still counts threads after the cap, while a new project beyond the cap is omitted.
- `/projects` opens the same list as a picker. Up and Down select, Enter opens the latest thread in the selected project, and Esc closes.
- The picker names the selected project's setup state: `trust: no setup config`, `trust: invalid setup config`, or `trust: trusted|untrusted | N setup commands`. `t` re-reads the config and opens a confirmation that lists the exact commands and the config digest; Enter re-reads again, refuses if the bytes changed, and only then writes trust with a `tui` audit row. `u` clears trust with its own audit row. A vanished trust-only project closes the picker instead of moving the cursor to another project. A dangling config symlink is reported as invalid, not missing.
- `s` opens a setup confirmation for a trusted config. Enter re-reads the file, requires the trust digest to still match, and starts the commands on a background thread so the TUI stays responsive. The report overlay shows each command, up to 40 output lines per command, its exit, the completed count, and the final status; Up and Down scroll, and Esc closes only after the run finishes. A `project.setup` audit row with actor `tui` records the config digest, status, and exit codes, not command text or output.
- `/task` and `/worktree` re-read the source repository config after creating the new checkout. A matching trust digest starts the same background setup report and runs the commands in the new worktree; an untrusted or changed config is skipped with a notice. The audit target remains the source repository root, and the worktree path is a separate payload field.
- Orchestration resolves the trusted setup once from the source identity root, then runs the same commands in every worker worktree before the implementor hook and provider turn. This covers `/multi --worktrees`, a normal orchestration run, and `baton spawn`. A missing, invalid, or untrusted config is skipped. A trusted command that fails stops only that worker, keeps the worktree for inspection, and never starts its provider turn. Each worker writes its own `project.setup` audit row with actor `local_cli`, the source root as target, and its worktree path in the payload. A cancelled run kills the running setup command, marks that worker cancelled, and records a `cancelled` setup result.
- The picker header names the thread that Enter opens for the selected row.
- A project root whose folder no longer exists or is not a directory is marked `missing`: `baton projects` prints `missing` before the root, `--json` carries `"missing": true`, and the `/projects` picker appends `| missing` to the row. An unreadable folder is not treated as missing.
- A thread whose workspace folder is missing pauses sends in the TUI: Enter keeps the prompt in the composer, names the path with `/move <path>`, and holds the queue drain, queue send, review notes, handoff, harness-command and dirty-confirm overlays, orchestration preview, custom commands, `/orchestrate`, `/multi`, `/retry`, auto-continue, a due limit retry, a rejected steer, and a background question answer. A blocked confirmation keeps its overlay, a due retry for a missing folder stays pending while another thread's due retry still fires, and a send rejected after its caller consumed the work restores the prompt, queue item, or review notes. Restoring the folder flips the hint to `workspace folder is back | enter sends your prompt again` without a keypress and Enter sends the kept prompt; `/move <path>` or switching threads clears the warning.
- An empty store prints or shows that no project exists yet instead of opening an empty picker.
- JSON uses schema version 1 and carries `path`, `name`, `threads`, `last_active`, `latest_thread`, and `latest_title` for every project.

## How to get to it (user POV)
Open the TUI and type `/projects`.

From a shell:
```sh
baton projects
baton projects --json
baton projects --limit 5
```

## Driving it with the unit harness
```sh
cargo test --locked --lib projects::tests
cargo test --locked --lib projects_picker_reports_a_project_without_threads
cargo test --locked --lib projects_picker_shows_and_changes_trust
cargo test --locked --lib project_trust_confirm_refuses_a_config_that_changed
cargo test --locked --lib project_setup_from_picker_reports_a_failure
cargo test --locked --lib untrusting_a_trust_only_project_closes_the_picker
cargo test --locked --lib trust_requests_picker_opens_the_confirm_and_approves
cargo test --locked --lib a_changed_config_blocks_approval_and_deny_settles_the_request
cargo test --locked --lib a_client_without_the_trust_scope_queues_a_request_instead
cargo test --locked --lib projects_picker_keeps_a_late_row_visible_on_a_short_area
cargo test --locked --lib a_dangling_config_symlink_is_invalid_not_missing
cargo test --locked --lib thread_project_root_is_stored_and_backfilled
cargo test --locked --lib projects_lists_recent_projects_and_opens_the_latest_thread
cargo test --locked --test core projects_json_lists_recent_projects_and_limit
cargo test --locked --test core projects_json_marks_a_missing_root
cargo test --locked --test core moving_a_thread_to_another_directory_moves_its_project_root
cargo test --locked --lib projects_picker_marks_a_missing_root
cargo test --locked --lib missing_workspace_pauses_enter_and_keeps_the_prompt
cargo test --locked --lib a_restored_workspace_lets_enter_send_again
cargo test --locked --lib a_missing_workspace_keeps_the_queue_on_turn_finish
cargo test --locked --lib a_missing_workspace_holds_a_due_limit_resume_until_the_folder_is_back
cargo test --locked --lib a_rejected_steer_is_queued_when_the_workspace_folder_is_missing
cargo test --locked --lib move_command_clears_a_missing_workspace_warning
cargo test --locked --lib switching_threads_clears_a_missing_workspace_warning
cargo test --locked --lib a_missing_workspace_holds_the_orchestrate_command_in_the_composer
cargo test --locked --test core project_add_registers_a_directory_and_projects_json_lists_it
cargo test --locked --test core project_remove_unregisters_a_project_and_keeps_threads
cargo test --locked --lib project_config::tests
cargo test --locked --lib project_setup::tests
cargo test --locked --lib orchestration_runs_a_trusted_setup_in_every_worker_worktree
cargo test --locked --lib orchestration_skips_an_untrusted_setup_config
cargo test --locked --lib a_failed_worker_setup_stops_only_that_worker_and_writes_an_audit_row
cargo test --locked --lib cancellation_kills_the_running_setup_command_and_reports_cancelled
cargo test --locked --lib cancellation_during_worker_setup_marks_the_worker_cancelled
cargo test --locked --lib worktree_command_runs_a_trusted_source_setup_in_the_new_worktree
cargo test --locked --lib worktree_command_skips_an_untrusted_setup_config
cargo test --locked --lib task_command_runs_a_trusted_source_setup_in_the_new_worktree
cargo test --locked --lib task_from_a_linked_worktree_uses_the_source_trust_root
cargo test --locked --test core project_setup_runs_only_after_trust_and_records_an_audit_row
cargo test --locked --test core project_setup_reports_a_failed_command_and_audits_it
bash local_docs/verification/project-setup-state-machine/run.sh
bash local_docs/verification/workspace-recovery-state-machine/run.sh
bash local_docs/verification/setup-cancel-state-machine/run.sh
cargo test --locked --lib registered_projects_upsert_and_list_by_recent_open
cargo test --locked --lib remove_project_is_idempotent_and_leaves_threads_alone
```

The module test creates a real repository and worktree, proves both threads land under the repository root, checks ordering, thread counts, the latest thread, and the limit, then removes the worktree and proves its thread keeps the repository project. The store test proves a live directory is stored at creation and a NULL root is backfilled by the version-12 migration. The registered-project tests cover upsert ordering and the merge of a zero-thread registered project with its first thread. The removal tests prove idempotence and that threads survive. The config tests cover the shared `baton.json` shape, limits, and symlink refusal. The setup tests cover the trust requirement, refusal of a stale digest, a successful command, a failed command, and both audit results. The shared setup module test proves automatic selection requires the exact digest, the command runs in the target worktree, and one audit row records the source root. The TLA+ gate proves explicit, worktree-triggered, and orchestration-worker runs need an explicit trust for the same digest and that editing a config cannot grant trust implicitly. The empty-store test proves no invented project. The TUI tests seed three projects, check the picker order and the `enter opens:` line, select another project, and require its latest thread to open. The trust tests check the untrusted and trusted header, the confirmation command list, a refused changed config, the `t` and `u` audit rows, the missing-config refusal, the trust-only untrust close, the short-area selected row, and dangling-symlink classification. The setup test runs a trusted command through the picker, waits for the background events, checks the report and completed audit row, and the failure test checks the failed notice and audit result. The worktree and task tests check that a trusted command runs in the new checkout, that an untrusted config never runs, and that the audit target is the source root. The linked-worktree test proves the task path resolves trust at the main repository identity root. The orchestration tests prove a two-task run prepares both worktrees, an untrusted config never runs, a failed setup stops only its worker with one failed audit row, and cancellation kills an in-flight setup command and marks its worker cancelled. The setup-cancel gate proves every command is accounted for, completion never runs short, and a cancelled run leaves no command running. The CLI test checks schema version 1, order, the limit, and plain output.

## PTY
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/slash_sweep.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence/projects-sweep
```

The sweep includes `/projects` and requires the picker header and the `enter opens:` line.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/workspace_recovery_probe.py \
  --binary target/debug/baton
```

The workspace recovery probe runs a fake Codex app server against a throwaway folder. It sends a normal prompt, deletes the folder, proves Enter pauses the send with the prompt still in the composer and no new turn recorded, restores the folder and checks the ready-to-send hint and the kept prompt sending, deletes the folder again, recovers with `/move`, checks the moved turn's cwd, and opens `/projects` to verify the `| missing` marker. It also checks `baton projects --json` and the plain `baton projects` output for the missing flag.

```sh
python3 .agents/skills/verify-baton/scripts/socket_trust_probe.py --binary target/debug/baton
python3 .agents/skills/verify-baton/scripts/trust_queue_probe.py --binary target/debug/baton
```

The socket probe proves a default grant is refused by `--trust`, then queues, dedupes, and writes no trust row through `--request-trust`. The queue probe drives `/trust` in a real TUI: the picker row, the exact hook, the requesting grant, the approval notice, and the queue, trust, and audit rows.

## Gotchas
- Registering a project does not create a thread. Enter on a zero-thread project reports the `baton -C <path>` command instead of switching.
- `/task`, `/worktree`, `baton task`, `/multi --worktrees`, orchestration workers, and `baton spawn` run only a trusted source config; an untrusted or changed config is skipped. A trusted setup failure stops the affected worker or task, not another worker. The TUI report shows at most 40 output lines per command. `baton project setup` and `baton task` print the full capped output. Orchestration workers discard setup stdout and stderr; the run report names the failing command number and exit code.
- Setup output can contain secrets. The report is transient and the audit row excludes command text and output. Other repo hooks and actions are not implemented. Registration removal never deletes threads and does not clear trust.
- Trust covers the `baton.json` bytes, not scripts that a command invokes. Review the commands and the scripts they call before trusting a project.
- Archived threads still count as project activity, so a project with only archived threads remains listed.
- A thread whose working directory is not a git repository is its own project and uses the stored path unchanged.
- Project names can collide. The path disambiguates them.
- A folder this process cannot read is not reported as missing; the provider reports the permission error. Only a deleted path or a non-directory root is marked missing.
