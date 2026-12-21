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

The terminal baseline carries a 1.0 percent worst-window budget. A quiet child that spends more than that budget fails it; the pre-change 32 ms poll measured 8.36 percent.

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

## Submit echo and spinner

Press Enter on a prompt while the harness takes ten seconds to answer. The
user row and the live spinner must reach the screen immediately; only the
answer waits.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/submit_echo_probe.py \
  --binary target/debug/baton --mode single --max-echo-ms 300 --max-spinner-ms 300
uv run --no-project python .agents/skills/verify-baton/scripts/submit_echo_probe.py \
  --binary target/debug/baton --mode orchestrate --max-echo-ms 300 --max-spinner-ms 300
```

The probe starts a scripted Codex app-server that holds the turn for ten
seconds, types `hi`, and measures the submitted row, a spinner frame, and the
delayed `LATE_REPLY`. Exit 0 requires the row within 300 ms, a spinner within
300 ms, and the reply after the hold. The installed 0.4.169 build measured
80 to 89 ms for the submitted row and 101 to 120 ms for a spinner frame across
single and orchestrate mode.

## Same-harness submit after a lost session

```sh
uv run --no-project python scripts/submit_sync_probe.py \
  --binary target/debug/baton \
  --max-ms 1000
```

The probe uses a fake `git` that sleeps five seconds on `status`, so a synchronous preview build is visible. With two stored messages, no native session, and the same Codex harness, the installed 0.4.91 binary showed `handoff preview` at 5,251 ms. The fixed build showed `Thinking` at 132 ms. A harness switch still opens the preview because that is the only case that needs approval for cross-harness egress.

## Expected

- The idle probe reports 0.00 percent p50 and maximum on this host. The pre-change binary reports a positive maximum and fails the 1.0 percent budget.
- Between input events, the TUI does not call `terminal.draw`.
- A visible transcript spinner, orchestration spinner, and loading file or grep picker keep 32 ms frames.
- The PTY reader wakes the loop when output arrives, a truncation reset happens, or the child exits. A quiet pane waits on that notifier, the 250 ms timer checks background channels and pumps the pane, and sustained output is coalesced into one frame every 32 ms.
- A running turn with streaming text, a shell command, setup, native rewind, or an in-flight limits read polls quickly but draws only when an event changes state.
- `poll_interval` falls back to 250 ms only when no work is in flight.
- The terminal probe measured 7.86 percent p50 and 8.41 percent maximum with a quiet `sleep 30` pane before the fix. Repeat runs after the event-driven wake measured 0.00 percent p50 with maxima of 0.489 to 0.497 percent, and the pre-change binary measured 8.36 percent and failed the 1.0 percent budget.
- A 200-chunk-per-second command measured 6.45 percent p50 and 7.47 percent maximum on the coalesced loop, against 6.46 and 6.99 percent for the previous 32 ms poll, so sustained output does not raise render CPU.
- Typing passes, and the provider stream in `rss_probe.py` still appears. The slash ratio gate drifts with the host's spawn control: the pre-change binary failed the same ratio on this host while the new binary was faster in absolute p95, so the baseline refresh is a separate change.

## Proof surface

`crates/baton-tui/src/tui/mod.rs` owns `needs_animation`, `poll_interval`, the event-driven `redraw` loop, and six scheduling tests: idle, a thinking turn versus streaming text, a background thinking turn, a background orchestration action, a loading file picker, and a live terminal that waits for output without animating. `crates/baton-core/src/pty.rs` `output_notify` and `a_pty_notifies_when_output_arrives` prove the reader wakes the loop. `TERMINAL_FRAME_INTERVAL` and `terminal_frames_are_capped_to_the_frame_interval` cap sustained output to one frame every 32 ms. `crates/baton-core/src/terminal.rs` `TerminalPane::pump` reports whether output, a reset, or an exit changed the pane, `resize` reports a size change so the first split layout and a window resize redraw, and `a_pane_reports_output_then_no_change_after_exit` proves a quiet finished pane reports no change.

## Non-goals

These probes do not measure terminal compositor GPU time. Fewer draws remove redraw work from the terminal, but the CPU result is the product gate. They also do not replace the RSS, startup, typing, or slash baselines.

# Provider turn latency

## User path

Run `baton exec` with a local provider. The first streamed delta should appear promptly, and the process should exit soon after the provider's last delta.

## Drive

```sh
uv run --no-project python scripts/turn_latency_probe.py \
  --binary target/debug/baton \
  --runs 15 \
  --warmup-runs 2 \
  --check scripts/turn-latency-baseline.json \
  --json
```

The probe starts an isolated home and working directory with a fake Codex app server. The fake emits 30 deltas 50 ms apart. It writes cross-process timestamps for its own start, first delta, and last delta, so the result separates provider startup, handshake, and forwarding from the total. Two warmup turns are discarded by default; the recorded baseline uses fifteen measured runs, summarized by the median, p95, and minimum.

## Expected

- First delta p50 at most 1000 ms and p95 at most 1500 ms.
- Process exit at most 5000 ms.
- The baseline gate checks the first-delta minimum and p50, the last-delta minimum, and the process minimum and p50 at a 20 percent tolerance. First-delta p95 is reported and has the absolute 1500 ms budget only, because its maximum is too noisy for a relative gate.
- The recorded warm baseline is 221 ms first delta p50, 236 ms p95, 1769 ms last delta, and 1791 ms process on Darwin arm64 debug. The breakdown is 179 ms from probe start to fake start, 0.3 ms handshake, and 49 ms forwarding. A baseline with minima and p50s scaled to 50 percent fails every relative metric.
- Before the turn-start optimization, five cold runs measured 451 ms first delta p50, 589 ms p95, 2011 ms last delta, and 2223 ms process. That revision measures 288 ms, 448 ms, 1945 ms, and 2088 ms on five cold runs, so the first-delta improvement is not only the discarded warmup. It uses a current-thread runtime for the pre-engine interrupt-handle pass and skips the pre-turn checkpoint when the working directory is not a git worktree.
- Provider spawn reads the child command, child start time, and owner start time in one `ps` query instead of three. A 24-sample interleaved A/B measured first-delta p95 at 467 ms before and 412 ms after, process at 2061 ms before and 2046 ms after, and handshake at 19.6 ms before and 0.3 ms after. The first-delta p50 moved from 293 to 290 ms.
- A directory outside Git now returns no project root after one failed Git query instead of retrying the same query, and a turn reuses the stored thread project root for its memory key. A 24-sample interleaved A/B in a non-Git directory moved first-delta p50 from 282 to 182 ms, provider start from 260 to 160 ms, and process from 2038 to 1937 ms. A 16-sample A/B in a Git repository moved those values from 231 to 188 ms, 208 to 169 ms, and 1911 to 1862 ms.
- Worktree state now runs only when `.git` exists at the working directory or an ancestor, with an explicit `GIT_DIR` keeping unusual layouts on the full Git path. Outside Git, the turn no longer runs a failing start status or an end checkpoint attempt after the provider finishes. A 24-sample interleaved A/B moved provider start from 190 to 150 ms and process from 1950 to 1777 ms; first-delta p50 moved from 201 to 193 ms. An 8-sample Git-repository A/B stayed within 5 ms of the previous p50 and 6 ms of the previous process, with the same code path.
- The current process start identity is cached once per process instead of spawning `ps` for every turn record, ownership check, claim, or orchestration run. A 24-sample A/B outside Git moved process from 1797 to 1779 ms; a 16-sample Git-repository A/B moved 1863 to 1844 ms.
- The provider's own schedule is 1500 ms, so the last-delta and process metrics include that delay.

## Proof surface

`scripts/turn_latency_probe.py` and `scripts/turn-latency-baseline.json`.

## Non-goals

This measures the CLI turn path against a fake local provider. It does not measure the TUI render path, live model latency, or network time.

# Harness sync budget

## User path

Send one prompt on a single harness and watch the reply row. The answer must appear within one second of the harness producing it, measured after the warm runtime is ready. In orchestrate mode, the coordinator and each dispatched worker must appear within one second of submit.

## Drive

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_agent_provider_probe.py \
  --binary target/debug/baton --max-reply-ms 1000 --settle-ms 750
uv run --no-project python .agents/skills/verify-baton/scripts/orchestrate_worker_probe.py \
  --binary target/debug/baton
uv run --no-project python .agents/skills/verify-baton/scripts/orchestrate_worker_probe.py \
  --binary target/debug/baton --fake-codex --max-dispatch-ms 1000 \
  --max-tab-ms 100 --max-click-ms 100
uv run --no-project python .agents/skills/verify-baton/scripts/harness_reply_sync_probe.py \
  --binary target/debug/baton --max-sync-ms 1000 --max-spinner-ms 500
uv run --no-project python .agents/skills/verify-baton/scripts/orchestrate_harnesses_probe.py \
  --binary target/debug/baton --max-dispatch-ms 1000
uv run --no-project python .agents/skills/verify-baton/scripts/dirty_checkpoint_sync_probe.py \
  --binary target/debug/baton --files 100000 --max-ms 1000
```

For a live app-sync check, run the real Codex probe with `CODEX_ICA_API_KEY` set:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/real_codex_sync_probe.py \
  --binary target/debug/baton --max-sync-ms 1000 --max-spinner-ms 500
```

The nightly Performance workflow runs these probes with the same one-second budget. Its orchestrate run uses `--fake-codex`, so it starts two workers from a scripted app-server, spends no model turn, and checks both dispatch rows plus the `/workers` picker and thread row. Without the flag, the orchestrate probe uses one real Codex turn for a live check. The all-harness probe starts one TUI per adapter family with a scripted Codex app-server, Claude CLI, ACP harness, or OpenCode server. Each checkout is a real Git repository with one dirty file, so the pre-turn checkpoint path runs. Baton renders `Thinking` after submit. Each fake emits a `SYNC_TOOL` row, then sends `SYNC_OK`. The probe requires the Codex fake to receive `turn/start` within 1,000 ms of submit, Baton to render the spinner within 500 ms, and both the tool row and final reply within 1,000 ms of their emit times.

`dirty_checkpoint_sync_probe.py` is the scale proof. It creates a dirty checkout with 100,000 tracked files, runs a scripted Codex app-server, records the instant the fake receives `turn/start` and the instant it emits a final-only `turn/completed`, then requires the first event at or below 1,000 ms and the final marker on screen at or below 1,000 ms from submit. The fake sends no text delta, so the screen can only show the answer through Baton's terminal-event adoption path.

The real Codex probe is a local integration check, not a nightly gate. It routes the real `codex` binary through a shim that timestamps each app-server stdout line, drives one isolated TUI turn, and fails when `Thinking` misses 500 ms or the tool row or final reply misses 1,000 ms from the app-server stdout emit. Both markers are absent from the prompt, and the probe fails if either marker appears there.

## Expected

- The ACP config-first mode change measured 498, 424, and 426 ms across three warm runs, a 426 ms median, after the previous fallback order measured 2,173 ms.
- The orchestrate probe measured `Orchestrating` at 180 ms, the coordinator row at 236 ms, the worker row at 365 ms, the `/workers` picker at 297 ms, and the worker thread row at 372 ms.
- The scripted two-worker probe now opens a running worker and waits for the tool row `DEEP_TOOL` and the non-prompt marker `WORKER_LIVE` in that worker's own thread. The final local run measured the tool row at 210 ms and the live marker at 281 ms from opening `/workers`; the picker appeared at 71 ms and the selected thread row at 142 ms from the command or 70 ms after the picker. The probe then checks that the stored `WORKER_DONE` reply replaces the live text. The same probe against the 0.4.26 binary failed because no live marker reached the thread.
- The all-harness reply probe measured emit-to-screen latency at 358 ms for Codex, 350 ms for Claude, 313 ms for ACP, and 312 ms for OpenCode. Submit-to-screen latency was 411, 701, 403, and 402 ms. All four adapter families stayed below 1,000 ms. A `--max-sync-ms 1` control failed at 345 ms, so the budget can fail the step.
- The same probe now gates the Thinking spinner and a `SYNC_TOOL` row for every adapter family. Three local runs measured the spinner at 122 to 147 ms, the tool row at 101 to 135 ms from its emit time, and the reply at 291 to 365 ms from its emit time. Submit-to-screen latency was 589 to 863 ms. Linux Performance run 47194446817 measured the spinner at 61 ms for all four families, the tool row at 130 to 133 ms, the reply at 297 to 300 ms, and submit-to-screen at 534 to 535 ms. A `--max-spinner-ms 1` control exited 1 with a null spinner measurement.
- The real Codex probe measured `Thinking` at 74 ms, the tool row at 61 ms from app-server stdout emit, and the reply at 304 ms from its emit. A `--max-sync-ms 1` control exited 1 with the tool row at 68 ms and the reply at 292 ms. Gemini through the Codex app-server was blocked by the ICA gateway because Gemini rejects `prompt_cache_key`; the same `gemini-3.7-flash` model passed a real Antigravity TUI plan turn with the row at 71 ms, `Thinking` at 141 ms, first reply at 2,270 ms, and final reply at 2,462 ms. The larger Antigravity times include model time.
- The all-harness orchestrate probe sends one plan task to Codex, Claude, ACP, and OpenCode at once. The scripted workers now stay open until the probe opens the deep dive. Three local runs measured all worker rows at 338 to 404 ms, all thread rows at 572 to 653 ms from the `/workers` command, and the opened Claude worker at 142 to 169 ms. Linux Performance run 47194446817 passed the step: orchestrating 66 ms, coordinator 127 ms, all worker rows 188 ms, picker 121 ms, all thread rows 182 ms, and the opened worker 122 ms. The probe spends no model turn.
- Linux Performance run 47167246604 passed both jobs. The `Sync budget` job measured the configured-agent reply at 189 ms; orchestrate rows at 68, 134, 200, 266, and 228 ms; the worker thread row at 296 ms; the live worker marker at 69 ms; and all four harness families at 355, 327, 355, and 352 ms emit-to-screen. The `Performance budgets` job passed in 2 minutes 15 seconds.
- The installed 0.4.25 binary with the scripted two-worker app-server measured `Orchestrating` at 197 ms, the coordinator row at 274 ms, the first worker row at 418 ms, both worker rows at 489 ms, the `/workers` picker at 265 ms, and the first worker thread row at 341 ms. Every value is below the 1,000 ms budget, and the probe spends no model turn.
- The installed 0.4.27 binary in the 100,000-file dirty checkout took 6,474 ms from submit to the fake receiving `turn/start` and 12,910 ms to show the final-only marker; the terminal event itself took 6,435 ms to reach the screen. A fresh 100,000-file fixture on the fixed release binary measured 710 ms from submit to `turn/start`, 792 ms to show the final marker, and 82 ms from the final event to the screen in `dirty-checkpoint-sync-1796355894`. Six warm runs on the reused fixture measured 560 to 689 ms, 642 to 743 ms, and 39 to 91 ms in `dirty-checkpoint-sync-1796355804`, `-1796355814`, `-1796355825`, `-1796355835`, `-1796355846`, and `-1796355741`. One post-build first run on the reused fixture measured 1,182 ms and is retained as an environment outlier in `dirty-checkpoint-sync-1796355720`; the 0.4.27 baseline is `dirty-checkpoint-sync-1796352956`.
- A checkpoint now reads one worktree snapshot, stages only the changed and untracked paths through a NUL-separated literal pathspec file, and reuses that snapshot for the tree, head, and post-turn comparison. A path that disappears between status and add falls back to the full scan. The 100,000-file run moved the stage step from 6,474 ms to the 560 to 710 ms submit-to-harness range above.
- The same all-harness run measured submit-to-harness `turn/start` at 327 ms for Codex. The tool row and reply stayed within 1,000 ms of their emit times for Codex, Claude, ACP, and OpenCode: tool emit-to-screen 90, 85, 103, and 124 ms; reply emit-to-screen 62, 143, 122, and 110 ms. Evidence: `harness-reply-sync-1796356025`.
- The all-harness orchestrate run measured `Orchestrating` at 222 ms, the coordinator at 286 ms, all four worker rows at 358 ms, the `/workers` picker at 71 ms, all thread rows at 694 ms, and the opened worker at 139 ms. Evidence: `orchestrate-harnesses-1796353110`.
- The real Codex ICA turn measured `Thinking` at 69 ms, the tool row at 43 ms from app-server stdout, and the reply at 294 ms from app-server stdout. Evidence: `real-codex-sync-1796353175`.
- A negative control with `--max-dispatch-ms 1` exited 1 and set a dispatch measurement to null, so the budget can fail the job.
- The pre-turn snapshot now spends two git processes instead of four. `worktree_root` runs only `rev-parse --show-toplevel` because the caller already confirmed a worktree, and one `status --porcelain=v2 --branch -z` scan returns the head commit and the changed paths together, replacing the separate `--is-inside-work-tree` check and `rev-parse --verify HEAD` call. The scan sets `status.aheadBehind=false`, since the ahead/behind counts are discarded; on the real checkout that cut `git status` itself from 340 ms to 220 ms.
- Installed 0.4.28 in the real 33,588-file checkout measured 915 ms to `turn/start` and 985 ms to the final marker under load average 9 to 11, where `git status` alone took 260 ms. The same 100,000-file fixture measured 940 to 1,042 ms to `turn/start` on that loaded machine and one run missed the 1,000 ms gate; quiet-machine runs of the same source measured 561 to 712 ms.
- Interleaved A/B on the real checkout under load 5.6 to 8, six pairs: the 0.4.28 binary measured 642 to 790 ms to `turn/start` and 712 to 857 ms to the final marker; the new binary measured 596 to 725 ms and 680 to 768 ms and won every pair. The new binary measured 662 ms to `turn/start` and 729 ms to the final marker on the 100,000-file fixture at load 7.
- Installed 0.4.28 with the real ICA model showed the user message and spinner at 89 ms, the tool row 74 ms from app-server emit, and the reply 294 ms from emit.
- The first execution of a freshly built binary can add seconds before any TUI work while macOS scans it; run the probe once to warm the binary and compare warm runs only.
- The config shape gets 250 ms and the set-mode fallback gets 500 ms. A silent config option falls back inside the budget; two silent shapes mark the mode unknown and fail closed inside the same budget. `a_silent_config_option_falls_back_within_one_second` and `two_silent_mode_shapes_fail_closed_within_one_second` pin the adapter paths.

## Event loop invariant

The TUI drains only input events that are already ready before a frame. A fixed drain wait, even 1 ms, is paid by every single keystroke and shows up on the typing budget gate; it coalesced bursts at the cost of per-key latency. `MAX_EVENTS_PER_FRAME` still bounds a continuous stream.
