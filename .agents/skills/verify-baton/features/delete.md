# Delete a session

## Sub-features

- `/delete` and `/delete this` name the active session; `/delete <id prefix or title>` resolves another stored thread in the project.
- `/delete ` lists completion rows for `this` plus every project thread id prefix, including archived threads, with each thread title.
- The confirmation (`Delete this session?`) names the resolved target as `<title> (<short id>)` on its own line and highlights `No, keep this session` by default with `Return to the current session`; `Yes, delete this session` carries `Permanently delete this session now`.
- A running turn shows `Stops the current turn and deletes this session, subagents and saved side chats. Cannot be undone.`; an idle thread shows `Also deletes subagents and saved side chats. Cannot be undone.`
- Enter on the default No, Escape, and typed text (including `y`) keep the session.
- Enter refuses while the full warning or target identity does not fit: the dialog shows `Resize to review` with the columns and rows needed.
- Confirming an active session with a turn in flight clears queued commands and compactions, sends one `EngineCommand::Interrupt`, shows `stopping the turn before deleting <title>`, and waits for that thread's `TurnFinished` or `TurnRejected` before deleting. A second `/delete` reports `a delete is already waiting for a turn to stop`, and an unrelated background turn does not consume the pending delete.
- A running inactive target, a pending orchestration, native rewind, native compaction, a running shell, or a pending sign-out refuses the delete with a wait notice. A running shell blocks deleting its own thread and any source whose saved side chats include the shell's thread, before the dialog opens and again when the delete runs.
- An idle target deletes immediately.
- Deletion runs in one immediate store transaction: recursive saved side chats (cycle safe), every thread-owned row, the threads row, `orchestration_tasks.thread_id` set to NULL, one `deleted_native_sessions` tombstone per removed `provider_sessions` row, and the `thread.delete` `operate` audit row. Queued messages are purged. Checkpoint refs under `refs/baton/checkpoints/<thread>/` are removed best effort after commit. The tombstones join `native_session_keys`, so the startup scan, `/sessions`, and `/import` no longer offer the deleted native transcript.
- Deleting the active session, or deleting a source while one of its saved side chats is active, clears the composer and selects the worker source tab or the nearest neighbor, or starts a fresh draft when no tab remains. Deleting an unrelated inactive session keeps the current thread.
- Bare `/delete` on a draft refuses with `send a message before deleting this thread`.
- A submission whose write transaction finds the thread row missing fails with `ThreadMissing` and writes no message, turn, or audit row.
- A failed or interrupted turn records its checkpoint before settling, so deleting a source cannot race with a saved side chat's checkpoint writes.

## How to get to it (user POV)

Type `/delete` in the composer on a saved thread, or `/delete <prefix or title>` for another project thread. Choose No or Yes with Up/Down, Left/Right, or Tab; Enter confirms and Escape cancels.

## Driving it with the PTY/CLI harness

```sh
cargo build
uv run python .agents/skills/verify-baton/scripts/delete_confirm_probe.py \
  --binary target/debug/baton
```

The probe seeds `running victim` and `idle victim` with `baton new`, drives a fake Codex app server in single mode, and proves the completion rows, the resolved target identity, an inactive delete blocked by a running shell, the running dialog, default No, typed `y`, the interrupt and pending hold, settlement, row cleanup, audit row, idle delete by prefix, draft refusal, and an imported Codex transcript staying deleted across a restart. It writes evidence under `local_docs/verification/evidence/delete-confirm-<suffix>/`.

## Proof

```sh
cargo test --locked --lib delete_thread
cargo test --locked --lib delete_confirmation
cargo test --locked --lib confirming_delete
cargo test --locked --lib pending_delete
```

Plus the `delete-confirm-state-machine` gate.

## Gotchas

- The confirmation needs the full warning width; a narrow terminal shows `Resize to review` and refuses Enter.
- The view transition guard suppresses a repeated Enter for one second after the dialog opens; pump before pressing Enter in PTY probes.
- `/delete` is allowed while a turn runs (with confirmation) and is not in the pending-submit hold list.
- Deleting a side chat leaves its source thread; deleting a source thread deletes its saved side chats.
