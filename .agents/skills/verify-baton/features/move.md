# Move a thread

## Sub-features
- `/move <path>` moves the current thread to an existing directory. Absolute, `~/`, and relative paths are accepted; the path is canonicalized and must be a directory.
- A stored thread updates its cwd and deletes every native provider session for that thread in one `BatonStore::move_thread_cwd` transaction. A draft thread updates only its in-memory cwd.
- `/move` with no argument prints `use /move <path>`. Completion after `/move ` offers recent project roots.
- A running turn or orchestration refuses the move and leaves the cwd unchanged.
- The move never runs a git command, so a staged file in the old working tree stays staged.
- No CLI move command exists; this is a TUI thread action.

## How to get to it (user POV)
Open a thread, type `/move /path/to/project`, and press Enter. The banner and status show the new cwd; the notice reports how many stored sessions were cleared.

## Driving it with verify-baton
```sh
cargo build
uv run --no-project python scripts/move_probe.py --binary target/debug/baton
```

The probe seeds a stored thread with codex and claude sessions, stages a file in the old git repo, drives `/move` in the real TUI, and checks the stored cwd, zero sessions, and the staged file.

## Gotchas
- macOS canonicalizes `/var` to `/private/var`; compare canonical paths in tests and probes.
- The old git index belongs to the old working tree. Moving the thread does not copy or rewrite it.
- A draft thread has no store row, so its move cannot clear sessions.
- The TUI refuses a move while a turn or orchestration is live; the completion list is a convenience, not a replacement for the path check.
