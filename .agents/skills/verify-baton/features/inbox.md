# Cross-thread attention inbox

## Sub-features
- `/inbox` lists threads with failed, unverified, interrupted, needs-input, or queued work.
- `baton inbox [--json]` exposes the same rows outside the TUI.
- Row shows the thread id prefix, title, latest status, and every attention reason.
- Up/Down selects a row; Enter opens that thread; Esc closes without changing the current thread.
- An empty inbox says so instead of opening an empty picker.
- Completed worker tasks with no PR or merge marker appear as `worker complete`.

## How to get to it (user POV)
Open the TUI and type `/inbox`.

From a shell:
```sh
baton inbox
baton inbox --json
```

## Driving it with the unit harness
```sh
cargo test --locked --workspace --lib inbox
cargo test --locked -p baton-core --lib inbox_accepts_json
cargo test --locked -p baton-tui --lib inbox_lists_attention_threads_and_opens_the_selected_one
```

The store test builds a failed turn plus a queued message, a clean completed
turn, a worker task waiting for input, and a completed unshipped worker. It
requires only the attention threads to be returned. The TUI test requires the
picker rows and Enter opening the target thread. The CLI test requires the JSON
flag.

## Gotchas
- The inbox is read-only. It does not acknowledge or clear a reason.
- `needs_input` is an orchestration task status. The task row for a worker thread is the source.
- The current thread may be absent when it has no attention reason. That is correct.
- A completed worker that already has a PR or merge marker is not an attention row.
