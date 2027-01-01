# ACP wake turn

## Sub-features
- An ACP agent may keep streaming after `session/prompt` resolves. When an idle pump sees a substantive self-started `session/update` for its session (a reply or thought chunk with non-empty text, a non-empty `agent_message` or `agent_thought` content block, `tool_call`, a `tool_call_update` whose status is not `completed` or `failed`, `plan`, or a non-null `plan_update`), it records the update in `wake_updates`, sets its wake flag and thread, calls the runtime, and stops watching.
- Usage, goal, compaction, mode, prompt-suggestion, state, empty thought, and session metadata frames are passive: they never open a wake turn.
- The runtime opens an inferred wake turn on the session's own thread: it creates a new durable turn row reusing the last turn's model and profile, stores no user message, skips the handoff, role prompt, hooks, and prompt suggestions, and applies the recorded wake update to the wake reply.
- The wake turn settles on a 20 second quiet timer (120 seconds while a tool call is running, refreshed by every substantive update, overridable through `BATON_ACP_WAKE_QUIET_MS` and `BATON_ACP_WAKE_CALL_QUIET_MS`), on the agent's own idle or requires_action `state_update`, on Stop, or on a closed connection. It ends completed on a timer or the agent idle state, interrupted on Stop or a `cancelled` stopReason, and failed on a closed connection.
- The idle pump re-arms after every settle, so a second self-started update opens its own wake turn and a later prompt still replies.
- A Stop arms a 5 second stop grace (`BATON_ACP_WAKE_STOP_GRACE_MS` overrides it): a substantive frame that trails the stopped work is dropped instead of opening a wake turn. The grace lives on the adapter, so it survives an idle pump restart and an ACP runtime replacement, and a new prompt clears it.
- Configured Kimi agents (`kimi`, `kimi-code`, or a command filename with a `kimi` token split on non-alphanumerics, case-insensitive; `kimiko` stays generic) select the Kimi ACP dialect. Kimi closes an unprompted turn with `usage_update`, so that frame ends an open wake turn instead of waiting for the quiet timer. Ending a Kimi wake turn settles the running background task roster it inherited while keeping tasks that started during that wake turn pinned for the next wake turn. Generic ACP agents keep the wake turn open on usage and leave the prior roster alone.
- Configured OpenCode ACP agents (`opencode-cli`, `opencode/vendor-agent`, or a command filename with an `opencode` token split on non-alphanumerics, case-insensitive; a configured agent cannot shadow the built-in `opencode` harness, so the probe names its agent `opencode-acp`) select the OpenCode ACP dialect: its wake turn ends on the quiet timer (usage stays passive) and settles the running roster it inherited, while a task started during the wake turn stays pinned for the next wake turn.

## How to get to it (user POV)
Run a prompt on an ACP thread and wait for its reply. When the agent sends a follow-up reply you never asked for, Baton shows it in the transcript under a new turn with no user message; send another prompt afterwards and it works as usual.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --test acp_adapter acp_wake_turn
cargo test --locked --test acp_adapter acp_new_send_clears_the_wake_stop_grace
cargo test --locked --test acp_adapter acp_kimi_wake_turn_ends_on_usage_and_settles_the_previous_roster
cargo test --locked --test acp_adapter acp_opencode_wake_turn_settles_the_previous_roster
cargo test --locked --lib configured_kimi_agents_select_the_kimi_dialect
cargo test --locked --lib configured_opencode_agents_select_the_opencode_dialect
cargo test --locked --lib usage_ends_a_wake_turn_only_for_the_kimi_dialect
cargo test --locked --lib settling_wake_background_drops_only_the_running_prior_roster
cargo test --locked --lib a_self_started_update_opens_an_inferred_turn
uv run --no-project python .agents/skills/verify-baton/scripts/acp_wake_turn_probe.py \
  --binary /tmp/baton-acp-wake \
  --evidence-dir local_docs/verification/evidence
uv run --no-project python .agents/skills/verify-baton/scripts/acp_kimi_wake_turn_probe.py \
  --binary /tmp/baton-acp-kimi-wake \
  --evidence-dir local_docs/verification/evidence
uv run --no-project python .agents/skills/verify-baton/scripts/acp_opencode_wake_turn_probe.py \
  --binary /tmp/baton-opencode-wake \
  --evidence-dir local_docs/verification/evidence
```

The generic probe starts the real TUI with a fake `grok` ACP agent (`BATON_ACP_WAKE_QUIET_MS=700`, `BATON_ACP_WAKE_STOP_GRACE_MS=1200`, `FAKE_ACP_WAKE_AFTER=0.5`, `FAKE_ACP_AFTER_STOP_WAIT=1.4`), sends `start a wake`, and requires: the composer, `PROMPT_REPLY`, the self-started `SELF_STARTED_WAKE_REPLY`, the wake turn stored as turn 2 completed with the assistant text and no user message, a second prompt's `SECOND_PROMPT_REPLY`, a third prompt's `THIRD_PROMPT_REPLY` interrupted with Ctrl+C (turn 4 interrupted), the `TRAILING_AFTER_STOP` chunk that trails the Stop absent from the screen and store while the grace holds, and the `LATE_WAKE_REPLY` sent after the grace stored as turn 5 completed with no user message (9/9).

The Kimi probe starts the real TUI with a configured fake `kimi` agent (`BATON_ACP_BACKGROUND_HOLD_SECS=1`, `BATON_ACP_WAKE_QUIET_MS=6000`, `BATON_ACP_WAKE_CALL_QUIET_MS=6000`), sends `start a kimi wake`, and requires 11 checks: the composer, `PROMPT_REPLY`, the `sleep 60` roster row at prompt settlement, `KIMI_WAKE_ONE` visible, turn 2 completed within 4 seconds of that visible wake chunk (before the 6 second quiet timer), `sleep 60` settled, `KIMI_WAKE_TWO` visible, `sleep 61` kept pinned after turn 3, `KIMI_WAKE_THREE` visible, `sleep 61` settled after turn 4, and turns 2, 3, and 4 stored completed with their assistant text and no user messages. The probe writes screens and `summary.json` under `local_docs/verification/evidence/acp-kimi-wake-turn-<suffix>/`.

The OpenCode probe starts the real TUI with a configured fake `opencode-acp` agent (`BATON_ACP_BACKGROUND_HOLD_SECS=1`, `BATON_ACP_WAKE_QUIET_MS=2000`, `BATON_ACP_WAKE_CALL_QUIET_MS=2000`), sends `start an opencode wake`, and requires 12 checks: the composer, `PROMPT_REPLY`, the `sleep 60` roster row, `OPENCODE_WAKE_ONE` visible, turn 2 completed after the 2 second quiet timer (at least 1.5 s and under 5 s after the chunk), `sleep 60` settled, `OPENCODE_WAKE_TWO` visible, a `usage_update` sent during that wake turn leaves it open until the same quiet timer (turn 3 completes at least 1.5 s after the chunk), `sleep 61` kept pinned after turn 3, `OPENCODE_WAKE_THREE` visible, `sleep 61` settled after turn 4, and turns 2, 3, and 4 stored with assistant text and no user messages (12/12 at `acp-opencode-wake-turn-1798766929-93867` on head `1f4ee2474`). The pre-change main binary `79aeec6b6` is the control: it fails `pinned_background_settled` at `acp-opencode-wake-turn-1798764871-98424`.

## Gotchas
- The fake agent sleeps `FAKE_ACP_WAKE_AFTER` after its first reply so the turn has settled and the idle pump owns the notification channel before the self-started chunk arrives.
- The adapter tests set the quiet timers through `AcpAdapter::with_wake_quiet` and the stop grace through `AcpAdapter::with_wake_stop_grace`; `wake_turn` reads the `BATON_ACP_WAKE_QUIET_MS` and `BATON_ACP_WAKE_CALL_QUIET_MS` overrides at call time, and `spawn_idle_background_pump` reads `BATON_ACP_WAKE_STOP_GRACE_MS`.
- The stop grace is stored on the adapter rather than on the pump or runtime, so a pump restart or a runtime replacement cannot forget a Stop; the pump clears the slot once the grace has elapsed.
- A dropped cancel sender waits forever in `wait_wake_cancel` so an uncancellable wake turn is never treated as cancelled.
- Build after committing so the binary's embedded commit matches `repo_commit`; the probe reports `provenance_match`.
- The Kimi dialect selection reads the configured agent key and the command's file name only; it tokenizes on non-alphanumerics after lowercasing, so `/opt/bin/kimi-code` selects Kimi and `/opt/bin/kimiko` stays generic. The integration test configures the generic key `local-acp` with the command `/opt/bin/kimi` through `AcpAdapter::configured_with_command`, while the PTY probe configures the key `kimi` through `build_adapters`. The OpenCode dialect uses the same token rule, except an agent key is tokenized whole (so `opencode/vendor-agent` selects OpenCode) while a command is read by its file name only (so `/opt/opencode/bin/agent` stays generic): the integration test configures the generic key `local-acp` with the command `/opt/bin/opencode`, and the PTY probe configures the key `opencode-acp` because a configured agent cannot shadow the built-in `opencode` harness; running the probe with `-p opencode` selects the built-in adapter and never reaches the ACP dialect.
- The Kimi probe uses a 6 second quiet timer and requires turn 2 to complete within 4 seconds of `KIMI_WAKE_ONE` appearing, so a binary that waits for the quiet timer fails `usage_ends_wake_before_quiet` instead of passing by timeout. The OpenCode probe sleeps 3 seconds between wake chunks so each 2 second quiet timer fires with a 1 second margin, sends a `usage_update` during the second wake turn, and requires turn 3 to complete at least 1.5 seconds after that chunk so a dialect that ends on usage fails `usage_keeps_wake_turn_open`.
- The formal contracts are two local gates: `acp-wake-turn-state-machine` covers the generic wake turn, quiet timers, idle state, cancel, close, re-arm, and Stop grace (13 mutants); `acp-kimi-wake-dialect-state-machine` covers Kimi usage ending the wake turn, settlement of the inherited roster, keeping the task started during the wake turn pinned, the next wake turn settling that pinned task, generic ACP keeping its turn and roster open, and the OpenCode dialect's quiet ending and roster settlement (10 mutants).
