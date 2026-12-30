# ACP compaction reports

## Sub-features
- A standard `compaction_update` notification maps to a `compact` tool row: `in_progress` starts with `compacting context`, `completed` finishes with `context compacted`, `failed` finishes as a failed row with `failed` or `failed: <reason>`, and `cancelled` finishes as a failed row with `cancelled`.
- OpenCode reports compaction through `session_info_update._meta["opencode/compaction"]` when the client does not advertise `session.compaction` (Baton keeps the strict built-in capability shape). `started` and `completed` map like the standard statuses; a `failed` marker with `aborted` or `compaction.interrupted` maps to `cancelled`, a `compaction.failed` defect with a multi-line cause shows `failed` without the cause, and any other error message becomes `failed: <reason>`.
- `compaction_summary_chunk` counts as turn activity so the turn does not settle early, but never joins the assistant reply or a tool row.
- Compaction reports queued before the next prompt are stale turn content and are dropped by the pre-prompt drain, like a trailing message chunk or idle `state_update`.

## How to get to it (user POV)
Run an ACP harness that compacts its own context during a turn (or configure a fake agent that reports compaction). The transcript shows a `compact` row while the compaction runs and its final state when it ends, with the provider's short error for a failure and no internal defect trace or summary text.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --lib adapters::acp::tests::acp_compaction
cargo test --locked --test acp_adapter acp_compaction_updates_reach_the_turn_events
uv run --no-project python .agents/skills/verify-baton/scripts/acp_compaction_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
JAVA_HOME=/opt/homebrew/opt/openjdk bash local_docs/verification/acp-compaction-state-machine/run.sh
```

The probe registers a fake configured ACP agent, sends a prompt, holds the first in-progress compaction until the running row is visible, then completes it, sends a summary chunk, an OpenCode hidden-defect marker, an aborted marker, and a standard failure with a reason. It checks the live running row, the persisted `✓ compact context compacted`, `✗ compact failed`, `✗ compact cancelled`, and `✗ compact failed: quota exceeded` rows, the final reply, and that no summary or defect trace reaches the transcript.

## Gotchas
- The fake agent must hold after `in_progress` until the probe writes the release file; otherwise the running row may be replaced before the screen snapshot.
- The OpenCode marker requires `messageId`; a marker without one is ignored, as is a `compaction_update` without `compactionId` or a known status.
- The formal contract lives in the local `acp-compaction-state-machine` gate: every report leaves a row, start and completion details match, failures and cancellations stay failed rows, a multi-line defect cause stays hidden, and summary chunks never join reply text; the five mutants catch ignoring a report, treating a summary as text, completing a failure, leaking a defect cause, and dropping a cancellation.
