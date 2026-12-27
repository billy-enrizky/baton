# PTY session

## What it is

`src/pty.rs` owns the one PTY subsystem the terminal surfaces share: a child on
a pseudo terminal, a reader thread, and a bounded scrollback. `/term` and the
project terminal build on this module.

## Sub-features

- `PtySession::open(program, args, cwd, env, cols, rows)` starts one child on a
  fresh pty through `portable-pty`, so macOS, Linux, and Windows share one code
  path instead of one per provider. The master reader starts before the child
  is spawned: macOS discards unread pty output when the last slave closes, so
  a command such as `/bin/echo` can otherwise write and exit before anything
  drains the master. A failed spawn drops the slave, which ends the reader with
  EIO.
- One reader thread appends output to a `VecDeque` capped at
  `PTY_SCROLLBACK_BYTES` (1 MiB). The oldest bytes are dropped and the snapshot
  reports `truncated`, so a chatty command cannot grow without bound.
- `write`, `resize`, `snapshot`, `try_wait`, and `kill` are the whole surface.
  `snapshot` returns the bytes, the truncation flag, and `finished`.
- `finished` is set after the reader loop ends, and the loop ends on EOF or on
  the EIO that Unix reports when the slave closes.
- `Drop` kills the child and joins the reader, because ending the child closes
  the slave and unblocks the read.

## What it does not do

- No terminal emulation here: the bytes are raw, and `src/terminal.rs` parses
  them for the pane.
- No provider integration. The ledger's arbitrary-CLI-agent row uses a
  configured command instead.

## Proof

```sh
cargo test --locked --lib pty:: -- --nocapture
```

The unit tests run a real `/bin/sh`: output and exit code, echo of written
bytes, a 2 MiB stream truncated to the 1 MiB cap, a resize followed by more
output, a killed `sleep`, the empty-program and zero-size refusals, and a macOS
load test that opens `/bin/echo` from eight workers while 24 spinners run. The
load test fails about one in a hundred fast exits under the old
reader-after-spawn ordering; the fixed ordering loses none.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/pty_fast_exit_probe.py \
  --binary target/debug/baton
```

The real TUI probe opens `/term /bin/echo PTYFASTnn` twelve times, requires
every marker on screen, closes the pane with Ctrl+G, and requires the composer
back. The fixed binary passed repeated runs with no lost marker; the old
reader-after-spawn ordering lost 11 to 14 of roughly 1,000 fast exits in the
load test.

```sh
local_docs/verification/pty-session-state-machine/run.sh
```

The gate models the child lifecycle, the reader-before-spawn ordering, and the
scrollback cap. Three mutants must fail: one lets the buffer grow past the cap,
one reports finished while the child is still running, and one lets the child
spawn before the master reader starts.

## Cost

The `portable-pty` dependency adds eight packages. A cold `cargo test --no-run`
in an empty target directory took 20.05 seconds against 20.22 seconds for the
same profile before the dependency, so the wall-clock cost measured inside noise
while user time rose by about 1.8 seconds.
