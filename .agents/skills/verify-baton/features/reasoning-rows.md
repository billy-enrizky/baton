# Reasoning rows

## Sub-features

- The Codex and Claude adapters emit `TurnEvent::ReasoningDelta` for streamed thoughts (`item/reasoning/summaryTextDelta`, `item/reasoning/textDelta`, `thinking_delta`, thinking blocks). The runtime forwarder buffers those deltas and flushes them as a stored `reasoning` message row, with the turn's provider and model, when the thought ends.
- Ordering is kept around the turn's grouped tool rows: a thought that arrives before the first tool call is written as soon as text, a tool start, or turn end flushes it; a thought after a tool call waits for the turn-end pass that writes the tool rows and is inserted right after them, so the stored order is `user`, `reasoning`, `tool`, `reasoning`, `assistant`. Empty and whitespace-only buffers are skipped. A failed pre-tool write keeps the buffered text and records the error; the turn records its checkpoint and settles `Failed` with that error, and a failed turn-end reasoning write uses the same checkpoint and failure handling as tool and subagent rows.
- The `messages` page keeps live reasoning beside the live answer: `live.reasoning` streams while `live.text` defaults to `""` before any answer delta arrives, and `live` is non-null when either field is non-empty. A pre-tool thought clears from `live.reasoning` at the first text delta or first tool start because the runtime persists it there; a post-tool thought stays live until settlement, so `live.reasoning` and `live.text` can both be populated while the answer streams. Both share the 64 KiB `trim_live_text` bound.
- Handoff never sends private reasoning: `windowed_messages` skips `role = "reasoning"` and `handoff_message_counts` excludes the rows from both the total and the considered counts. Stored compaction filters `reasoning` rows before its minimum-message check and summary, so a private thought cannot re-enter handoff context as `[reasoning]` text inside an assistant summary.
- The TUI renders a stored `reasoning` row as `thinking` with the bounded `reasoning_preview`: the preview is a single whitespace-collapsed line capped at 240 graphemes with an ellipsis when truncated, and it resets the last assistant identity label the way a user row does.
- The extension renders a live `Reasoning` row (open, streaming) above the live answer, then a stored `Thought` row (closed, opens on click, markdown body, never collapses inside its own disclosure, does not steal the `Worked for` label). Worker panes label the role `Thought`.

## How to get to it (user POV)

Run a Codex or Claude turn that streams a thought. While the turn runs the extension shows an open `Reasoning` row above the answer, and the TUI shows its `thinking` block. After the turn settles, reload the thread: the extension shows a closed `Thought` row at the place the thought occurred, before or after a tool row, and opening it shows the full thought.

## Driving it with the PTY/CLI harness

```sh
cargo test --locked --lib reasoning
uv run --no-project python .agents/skills/verify-baton/scripts/reasoning_row_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

The probe configures a fake Codex app server that streams a first thought, holds two seconds, runs one command, holds two seconds, streams a second thought, holds two seconds, sends the answer delta, holds two seconds, then completes. It drives the real `baton serve` socket with a scoped grant: while the first thought streams, `messages` must report `live.reasoning == "Weighing the parser first. "`, `live.text == ""`, and `streaming == true`; when the tool starts, the stored transcript must carry the first reasoning row while `live` is null and the turn is still running; after the tool, the second thought must stream live with an empty `live.text` and no second stored row; when the answer delta arrives, `live.text == "answer"` and `live.reasoning == "Checking the loader."` must both be present; after the turn settles the stored roles must be `user`, `reasoning`, `tool`, `reasoning`, `assistant` in that order, both reasoning rows carry `provider: codex` and `turn: 1`, and the answer stays last. It writes evidence under `local_docs/verification/evidence/reasoning-row-<suffix>/`.

## Gotchas

- Pre-tool thought is written when the first tool starts, and post-tool thought waits for the turn-end tool write so it lands after the tool rows; both use the trimmed text.
- Live reasoning and the live answer share one entry and one 64 KiB cap each; `messages` returns `live` when either is non-empty. Pre-tool reasoning clears at its flush boundary and post-tool reasoning stays live beside the answer until settlement, so one response can carry both fields while its answer streams.
- Handoff excludes reasoning rows from the considered count as well as the payload, so a thread's private thinking never enters the next prompt or the unseen count.
- Stored reasoning rows have no host-measured span, so the extension's settled headline is `Thought`, not `Thought for Ns`; the live headline is `Reasoning`.
- The live block clears at a pre-tool flush and when the turn settles; the stored row remains and must not be shown again in the live block.
