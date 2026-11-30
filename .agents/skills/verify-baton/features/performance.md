# Idle CPU and redraw scheduling

## User path

Leave the TUI open at an empty composer. It should not repaint on a timer or keep the terminal compositor busy. Type a character, run a slash command, start a turn, or open a loading picker and the screen should still update immediately.

## Drive

Build the debug binary once:

```sh
cargo build
```

Measure idle CPU with five two-second windows:

```sh
uv run --no-project python scripts/idle_cpu_probe.py \
  --binary target/debug/baton \
  --check scripts/idle-cpu-baseline.json \
  --json
```

The probe starts an isolated home and working directory, waits for `Ask anything`, drains startup output, then samples CPU from `ps`. Exit 0 requires at least one CPU window, a clean Ctrl+C exit, and an idle maximum at or below the 1.0 percent absolute budget.

Prove input latency and real events still repaint:

```sh
uv run --no-project python scripts/typing_probe.py \
  --binary target/debug/baton \
  --check scripts/typing-baseline.json \
  --repeat 3 \
  --json
uv run --no-project python scripts/typing_probe.py \
  --binary target/debug/baton \
  --slash \
  --check scripts/slash-baseline.json \
  --repeat 3 \
  --json
uv run --no-project python scripts/rss_probe.py \
  --binary target/debug/baton \
  --json
```

`rss_probe.py` also runs a fake Codex turn that streams deltas, so a pass proves background turn events still reach the screen.

## Expected

- The idle probe reports 0.00 percent p50 and maximum on this host. The pre-change binary reports a positive maximum and fails the 1.0 percent budget.
- Between input events, the TUI does not call `terminal.draw`.
- A visible transcript spinner, orchestration spinner, loading file or grep picker, and a live terminal keep 32 ms frames.
- A running turn with streaming text, a shell command, setup, native rewind, or an in-flight limits read polls quickly but draws only when an event changes state.
- `poll_interval` falls back to 250 ms only when no work is in flight.
- Typing and slash gates still pass, and the provider stream in `rss_probe.py` still appears.

## Proof surface

`src/tui/mod.rs` owns `needs_animation`, `poll_interval`, the event-driven `redraw` loop, and five scheduling tests: idle, a thinking turn versus streaming text, a background thinking turn, a background orchestration action, and a loading file picker.

## Non-goals

This probe does not measure terminal compositor GPU time. Fewer draws remove redraw work from the terminal, but the CPU result is the product gate. It also does not replace the RSS, startup, typing, or slash baselines.
