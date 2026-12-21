# PTY session

## What it is

`crates/baton-core/src/pty.rs` owns the one PTY subsystem the terminal surfaces will share: a
child on a pseudo terminal, a reader thread, and a bounded scrollback. It is a
foundation module. No TUI surface and no provider adapter uses it yet.

## Sub-features

- `PtySession::open(program, args, cwd, env, cols, rows)` starts one child on a
  fresh pty through `portable-pty`, so macOS, Linux, and Windows share one code
  path instead of one per provider.
- One reader thread appends output to a `VecDeque` capped at
  `PTY_SCROLLBACK_BYTES` (1 MiB). The oldest bytes are dropped and the snapshot
  reports `truncated`, so a chatty command cannot grow without bound.
- `write`, `resize`, `snapshot`, `try_wait`, and `kill` are the whole surface.
  `snapshot` returns the bytes, the truncation flag, and `finished`.
- `finished` is set after the reader loop ends, and the loop ends on EOF or on
  the EIO that Unix reports when the slave closes.
- `Drop` kills the child and joins the reader, because ending the child closes
  the slave and unblocks the read.

## What it does not do (yet)

- No terminal emulation: the bytes are raw, and a surface must interpret them.
- No TUI pane, input routing, or focus handling.
- No provider integration. The ledger's arbitrary-CLI-agent row needs this
  module plus a config-declared command and a settings surface.

## Proof

```sh
cargo test --locked -p baton-core --lib pty:: -- --nocapture
```

Six tests run a real `/bin/sh`: output and exit code, echo of written bytes, a
2 MiB stream truncated to the 1 MiB cap, a resize followed by more output, a
killed `sleep`, and the empty-program and zero-size refusals.

```sh
local_docs/verification/pty-session-state-machine/run.sh
```

The gate models the child lifecycle and the scrollback cap. Two mutants must
fail: one lets the buffer grow past the cap, and one reports finished while the
child is still running.

## Cost

The `portable-pty` dependency adds eight packages. A cold `cargo test --no-run`
in an empty target directory took 20.05 seconds against 20.22 seconds for the
same profile before the dependency, so the wall-clock cost measured inside noise
while user time rose by about 1.8 seconds.
