# Output sanitization

## What it proves

Provider and child-process text cannot drive the host terminal. Complete CSI, OSC, DCS, SOS, PM, and APC sequences are stripped from the whole text before the control sanitizer runs, so a sequence split across two provider updates is removed as a whole and its payload never appears. Every remaining C0 control except newline and tab, DEL, C1, bidi controls, and the invisible space, non-joiner, and word-joiner are replaced. U+200D survives so emoji sequences render normally.

## Proof

This surface has no PTY proof, and that is deliberate. Baton's own drawing emits legitimate escape sequences for cursor and color control, so a PTY byte scan cannot separate baton's escapes from an injected one. Use the unit proofs instead.

```sh
cargo test --locked --workspace --lib sanitize
cargo test --locked -p baton-tui --lib transcript_render_never_emits_child_control_sequences
cargo test --locked -p baton-tui --lib shell_overlay_never_emits_child_control_sequences
cargo test --locked -p baton-tui --lib shell_notice_never_carries_control_sequences
```

`transcript_render_never_emits_child_control_sequences` builds a history row containing an OSC title write, a BEL, and a CSI erase, renders it through `draw`, and asserts the buffer has no ESC or BEL, keeps the text around the sequences, and never shows the spoofed title or a replacement glyph. It fails if the sanitizer is removed from the render path, so it proves the wiring. `a_rendered_text_strips_a_sequence_split_across_updates` proves the combined sanitizer handles a CSI or OSC assembled from separate pushes. `a_split_escape_never_reaches_the_streaming_screen` applies split deltas through the real turn-event path and renders the screen. `a_rendered_text_still_replaces_a_lone_control` keeps the lone-control behavior. `shell_overlay_never_emits_child_control_sequences` runs a real `!` command that prints an OSC title, a BEL, and a right-to-left override, then renders the captured result through the overlay: no control or bidi character reaches the buffer and the replacement character does. `shell_notice_never_carries_control_sequences` hands the completion notice a `ShellResult` built without the capture path and requires a clean exit notice. The notice no longer repeats the command; the transcript header carries the sanitized command. `command_and_output_are_sanitized_for_echo` proves the shell boundary sanitizes the command it stores as well as the output.

## Manual check

Use the unit tests above. A live-provider transcript may echo control lookalike text, but the host terminal never receives the child sequence.

## Limits

- The one-shot `!` shell command sanitizes its captured output and the stored command in `crates/baton-core/src/shell.rs`, and the overlay and the notice sanitize again; an interactive PTY surface is not implemented.
- JSON output is intentionally raw and must not be sanitized.
- Ratatui already drops C0 at the cell level, so the transcript is defence in depth; the CLI stdout path is the one without a second line of defence.
- The streaming buffer keeps the provider deltas raw and sanitizes the accumulated text at render time. A sequence split across deltas therefore has no chunk boundary to lose. The fast path borrows when there is no escape or control character, so a clean frame does not allocate.
