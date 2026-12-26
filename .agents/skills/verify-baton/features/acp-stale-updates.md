# ACP stale updates

## Sub-features
- ACP carries no turn id, so the adapter treats `session/update` frames as belonging to the prompt that is open when they are read.
- Before writing `session/prompt`, `AcpAdapter::start_turn` takes its notification receiver and drains the notifications already queued. Turn content the agent sent after the previous reply belongs to no prompt, so a stale `agent_message_chunk` cannot join the new transcript and a stale idle `state_update` cannot settle the new turn early.
- Session-scoped updates in that queue are applied instead of dropped: `session_info_update` goal metadata reaches `TurnEvent::ThreadGoal`, `current_mode_update` updates the remembered mode, and `usage_update` updates the context reading. They belong to no turn, so a goal clear or context reading reported between prompts survives the drain.
- The drain only covers notifications already in the channel when it runs. `spawn_reader` can enqueue an old frame after `try_recv()` returns empty, including while `start_turn` waits for the writer; that frame is read as the next turn's because ACP carries no turn id.
- The drain runs before the write, so the agent's first new-turn frames are kept; a frame that arrives after the write belongs to the new turn.

## How to get to it (user POV)
Run two turns on one ACP thread. A trailing chunk or idle update the agent sends between the turns must not appear in the second answer, and the second turn must wait for the agent's reply to the second prompt.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --test acp_adapter acp_drops_updates_queued_after_the_previous_reply
uv run python .agents/skills/verify-baton/scripts/acp_stale_update_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

The probe registers a fake configured ACP agent, sends `turn one`, waits for its reply and for the agent's trailing chunk plus idle update, then sends `turn two`. It proves turn 2 is still running while the agent withholds its reply, that `STALE_AFTER_REPLY` is not visible, that the last stored assistant message is `second reply`, and that the transcript never shows the stale marker. The unit test drives the same sequence and fails with `turn 2 settled on the stale idle before the agent replied` when the drain is removed.

## Gotchas
- The fake agent must sleep after sending the first reply before emitting the stale frames, so the first turn's reply drain has already run and the frames are left in the notification channel for the next turn.
- The probe writes a `prompt2.seen` marker and holds the second reply behind a release file, so an early settle is observed instead of racing the fake's reply.
- Build after committing so the binary's embedded commit matches `repo_commit`; the probe reports `provenance_match`.
- The formal contract lives in the local `antigravity-post-settle-state-machine` gate: turn frames queued before the receiver take and drain never enter the next turn, a goal report queued before the drain stays applied, and the `late_frame_leak` and `goal_drop` mutants skip or discard them.
