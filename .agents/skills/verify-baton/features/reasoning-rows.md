# Reasoning rows

## Sub-features

- The Codex and Claude adapters emit `TurnEvent::ReasoningDelta` for streamed thoughts (`item/reasoning/summaryTextDelta`, `item/reasoning/textDelta`, `thinking_delta`, thinking blocks). The runtime forwarder buffers those deltas and flushes them as a stored `reasoning` message row, with the turn's provider and model, when the thought ends.
- Ordering is kept around the turn's grouped tool rows: a thought that arrives before the first tool call is written as soon as text, a tool start, or turn end flushes it; a thought after a tool call waits for the turn-end pass that writes the tool rows and is inserted right after them, so the stored order is `user`, `reasoning`, `tool`, `reasoning`, `assistant`. Empty and whitespace-only buffers are skipped.
- The `messages` page keeps live reasoning beside the live answer: `live.reasoning` streams while `live.text` stays empty, and `live` is non-null when either exists. Both share the 64 KiB `trim_live_text` bound.
- Handoff never sends private reasoning: `windowed_messages` skips `role = "reasoning"` and `handoff_message_counts` excludes the rows from both the total and the considered counts.
- The TUI renders a stored `reasoning` row as `thinking` with the bounded `reasoning_preview`, and resets the last assistant identity label the way a user row does.
- The extension renders a live `Reasoning` row (open, streaming) above the live answer, then a stored `Thought` row (closed, opens on click, markdown body, never collapses inside its own disclosure, does not steal the `Worked for` label). Worker panes label the role `Thought`.

## How to get to it (user POV)

Run a Codex or Claude turn that streams a thought. While the turn runs the extension shows an open `Reasoning` row above the answer, and the TUI shows its `thinking` block. After the turn settles, reload the thread: the extension shows a closed `Thought` row at the place the thought occurred, before or after a tool row, and opening it shows the full thought.

## Driving it with the PTY/CLI harness

```sh
cargo test --locked --lib reasoning
uv run --no-project python .agents/skills/verify-baton/scripts/reasoning_row_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

The probe configures a fake Codex app server that streams a first thought, holds two seconds, runs one command, streams a second thought, then answers. It drives the real `baton serve` socket with a scoped grant: while the fake holds, `messages` must report `live.reasoning == "Weighing the parser first. "`, `live.text == ""`, and `streaming == true`; after the turn settles the stored roles must be `user`, `reasoning`, `tool`, `reasoning`, `assistant` in that order, both reasoning rows carry `provider: codex` and `turn: 1`, and the answer stays last. It writes evidence under `local_docs/verification/evidence/reasoning-row-<suffix>/`.

## Gotchas

- Pre-tool thought is written when the first tool starts, and post-tool thought waits for the turn-end tool write so it lands after the tool rows; both use the trimmed text.
- Live reasoning and the live answer share one entry and one 64 KiB cap each; `messages` returns `live` when either is non-empty.
- Handoff excludes reasoning rows from the considered count as well as the payload, so a thread's private thinking never enters the next prompt or the unseen count.
- Stored reasoning rows have no host-measured span, so the extension's settled headline is `Thought`, not `Thought for Ns`; the live headline is `Reasoning`.
- The live block clears when the turn settles while the stored row remains.
