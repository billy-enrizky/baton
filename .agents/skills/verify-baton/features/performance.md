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

The same probe measures an open terminal pane. `--terminal-command` opens `/term <value>`, waits for the pane header, samples the same windows, and closes the pane with Ctrl+G before quitting:

```sh
uv run --no-project python scripts/idle_cpu_probe.py \
  --binary target/debug/baton \
  --terminal-command 'sleep 30' \
  --check scripts/idle-cpu-terminal-baseline.json \
  --json
```

The terminal baseline carries a 2.0 percent worst-window budget. A quiet child that still redraws every frame fails it.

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
- A visible transcript spinner, orchestration spinner, and loading file or grep picker keep 32 ms frames.
- An open terminal polls its child every 32 ms and draws only when output arrived, a truncation reset happened, or the child exited.
- A running turn with streaming text, a shell command, setup, native rewind, or an in-flight limits read polls quickly but draws only when an event changes state.
- `poll_interval` falls back to 250 ms only when no work is in flight.
- The terminal probe measured 7.86 percent p50 and 8.41 percent maximum with a quiet `sleep 30` pane before the fix. Repeat runs after the fix measured at or below 0.50 percent p50 and about 1 percent maximum, and the pre-change binary measured 7.92 percent and failed the 2.0 percent budget.
- Typing passes, and the provider stream in `rss_probe.py` still appears. The slash ratio gate drifts with the host's spawn control: the pre-change binary failed the same ratio on this host while the new binary was faster in absolute p95, so the baseline refresh is a separate change.

## Proof surface

`src/tui/mod.rs` owns `needs_animation`, `poll_interval`, the event-driven `redraw` loop, and six scheduling tests: idle, a thinking turn versus streaming text, a background thinking turn, a background orchestration action, a loading file picker, and a live terminal that polls fast without animating. `src/terminal.rs` `TerminalPane::pump` reports whether output, a reset, or an exit changed the pane, `resize` reports a size change so the first split layout and a window resize redraw, and `a_pane_reports_output_then_no_change_after_exit` proves a quiet finished pane reports no change.

## Non-goals

These probes do not measure terminal compositor GPU time. Fewer draws remove redraw work from the terminal, but the CPU result is the product gate. They also do not replace the RSS, startup, typing, or slash baselines.
