# ACP wake turn

## Sub-features
- An ACP agent may keep streaming after `session/prompt` resolves. When an idle pump sees a substantive self-started `session/update` for its session (a reply or thought chunk with non-empty text, a non-empty `agent_message` or `agent_thought` content block, `tool_call`, a `tool_call_update` whose status is not `completed` or `failed`, `plan`, or a non-null `plan_update`), it records the update in `wake_updates`, sets its wake flag and thread, calls the runtime, and stops watching.
- Usage, goal, compaction, mode, prompt-suggestion, state, empty thought, and session metadata frames are passive: they never open a wake turn.
- The runtime opens an inferred wake turn on the session's own thread: it creates a new durable turn row reusing the last turn's model and profile, stores no user message, skips the handoff, role prompt, hooks, and prompt suggestions, and applies the recorded wake update to the wake reply.
- The wake turn settles on a 20 second quiet timer (120 seconds while a tool call is running, refreshed by every substantive update, overridable through `BATON_ACP_WAKE_QUIET_MS` and `BATON_ACP_WAKE_CALL_QUIET_MS`), on the agent's own idle or requires_action `state_update`, on Stop, or on a closed connection. It ends completed on a timer or the agent idle state, interrupted on Stop or a `cancelled` stopReason, and failed on a closed connection.
- The idle pump re-arms after every settle, so a second self-started update opens its own wake turn and a later prompt still replies.

## How to get to it (user POV)
Run a prompt on an ACP thread and wait for its reply. When the agent sends a follow-up reply you never asked for, Baton shows it in the transcript under a new turn with no user message; send another prompt afterwards and it works as usual.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --test acp_adapter acp_self_started_update_opens_a_wake_turn_and_rearms
cargo test --locked --lib a_self_started_update_opens_an_inferred_turn
uv run --no-project python .agents/skills/verify-baton/scripts/acp_wake_turn_probe.py \
  --binary /Users/billy/Documents/baton/target/debug/baton \
  --evidence-dir /Users/billy/Documents/baton/local_docs/verification/evidence
```

The probe starts the real TUI with a fake `grok` ACP agent (`BATON_ACP_WAKE_QUIET_MS=700`, `FAKE_ACP_WAKE_AFTER=0.5`), sends `start a wake`, and requires: the composer, `PROMPT_REPLY`, the self-started `SELF_STARTED_WAKE_REPLY`, the wake turn stored as turn 2 completed with the assistant text and no user message, and a second prompt's `SECOND_PROMPT_REPLY` (5/5 at `acp-wake-turn-1798736980-54747`).

## Gotchas
- The fake agent sleeps `FAKE_ACP_WAKE_AFTER` after its first reply so the turn has settled and the idle pump owns the notification channel before the self-started chunk arrives.
- The adapter tests set the quiet timers through `AcpAdapter::with_wake_quiet`; `wake_turn` reads the `BATON_ACP_WAKE_QUIET_MS` and `BATON_ACP_WAKE_CALL_QUIET_MS` overrides at call time.
- A dropped cancel sender waits forever in `wait_wake_cancel` so an uncancellable wake turn is never treated as cancelled.
- Build after committing so the binary's embedded commit matches `repo_commit`; the probe reports `provenance_match`.
- The formal contract lives in the local `acp-wake-turn-state-machine` gate: a passive frame never wakes, the pump signals only the session's own thread, the signalling update is applied, one wake turn is live at a time, the plain quiet timer never ends a running call, the agent idle state ends the turn, Stop ends interrupted, a closed connection fails, the wake turn keeps its own row and no user message, and the pump re-arms after settle; 11 mutants are caught.
