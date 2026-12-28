# PTY session

## What it is

`src/pty.rs` owns the one PTY subsystem the terminal surfaces share: a child on
a pseudo terminal, a reader thread, and a bounded scrollback. `/term` and the
project terminal build on this module.

## Sub-features

- `PtySession::open(program, args, cwd, env, cols, rows)` starts one child on a
  fresh pty through `portable-pty`, so macOS, Linux, and Windows share one code
  path instead of one per provider. The reader thread holds the parent slave
  open until the child exits and the master buffer is drained: macOS discards
  unread pty output when the last slave closes, and even a reader thread
  started before the child can be preempted before its first `read()`. On Unix
  the reader polls the master descriptor, reads buffered output, checks the
  shared child state, drains everything still readable after the child exits,
  and then drops the slave so the next read sees EIO. On other platforms it
  keeps the existing blocking reader and drops the slave after spawn.
- One reader thread appends output to a `VecDeque` capped at
  `PTY_SCROLLBACK_BYTES` (1 MiB). The oldest bytes are dropped and the snapshot
  reports `truncated`, so a chatty command cannot grow without bound.
- `write`, `resize`, `snapshot`, `try_wait`, and `kill` are the whole surface.
  `snapshot` returns the bytes, the truncation flag, and `finished`.
- The reader caches the child exit status in the shared child state, so
  `try_wait` reports the same exit after the reader observes it.
- `finished` is set after the reader loop ends, and the loop ends on EOF or on
  the EIO that Unix reports when the slave closes.
- `Drop` sets the shutdown flag, kills the child, and joins the reader, so the
  join cannot wait on a pinned slave.

## What it does not do

- No terminal emulation here: the bytes are raw, and `src/terminal.rs` parses
  them for the pane.
- No provider integration. The ledger's arbitrary-CLI-agent row uses a
  configured command instead.

## Proof

```sh
cargo test --locked --lib pty:: -- --nocapture
```

The ten unit tests run a real `/bin/sh`: output and exit code, echo of written
bytes, a 20,000-byte fast exit that exceeds one read chunk, a 2 MiB stream
truncated to the 1 MiB cap, a resize followed by more output, a killed `sleep`,
the empty-program and zero-size refusals, one read per byte, and a macOS load
test that opens `/bin/echo` from eight workers while 24 spinners run. The load
test stops waiting as soon as the session is finished and counts a missed
marker only when the output never arrived, so it checks output preservation
rather than a fixed scheduling delay.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/pty_fast_exit_probe.py \
  --binary target/debug/baton
```

The real TUI probe opens `/term /bin/echo PTYFASTnn` twelve times, requires
every marker on screen, closes the pane with Ctrl+G, and requires the composer
back.

```sh
local_docs/verification/pty-session-state-machine/run.sh
```

The gate models the child lifecycle, the held and closed slave, the unread
master buffer, and the scrollback cap. Three mutants must fail: one lets the
buffer grow past the cap, one closes the slave before the child exits and the
reader drains (the fast-exit loss), and one reports finished while the child is
still running.

## Cost

The `portable-pty` dependency adds eight packages. The reader adds one `poll`
call with a 50 ms timeout and one nonblocking `try_wait` per live PTY when it is
idle, on the same single reader thread and with no new allocation per read.
Startup, rendering, provider turns, and the CI critical path are unchanged.
