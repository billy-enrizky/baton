# Move a thread

## Sub-features
- `/move <path>` moves the current thread to an existing directory. Absolute, `~/`, and relative paths are accepted; the path is canonicalized and must be a directory.
- A stored thread updates its cwd, moves its `project_root` to the new directory's repository identity root (or the directory itself outside Git), and deletes every native provider session for that thread in one `BatonStore::move_thread_cwd` transaction. A draft thread updates only its in-memory cwd and project root.
- `/move` with no argument prints `use /move <path>`. Completion after `/move ` offers recent project roots.
- A running turn or orchestration refuses the move and leaves the cwd unchanged.
- `/move` clears a missing-workspace warning and lets the next prompt send in the new directory. Clear the composer first (ctrl+u) to type `/move`, which drops the kept prompt.
- The move never runs a git command, so a staged file in the old working tree stays staged.
- An open split or full-screen terminal that followed the old cwd restarts the same command in the new directory. A terminal opened for its own directory stays there. If the new terminal cannot open, the old one keeps running and the notice names the error.
- `baton move <path>` moves the thread selected by global `-t/--thread`, or the newest thread in the current `-C` directory. It accepts the same path rules, refuses open work and invalid paths, clears sessions, and supports `--json` schema 1 with `thread_id`, `cwd`, and `cleared_sessions`.

## How to get to it (user POV)
Open a thread, type `/move /path/to/project`, and press Enter. The banner and status show the new cwd; the notice reports how many stored sessions were cleared.

## Driving it with verify-baton
```sh
cargo build
uv run --no-project python scripts/move_probe.py --binary target/debug/baton
```

The probe seeds a stored thread with codex and claude sessions, stages a file in the old git repo, drives `/move` in the real TUI, and checks the stored cwd, zero sessions, and the staged file.

For the terminal follow, run `uv run --no-project python scripts/terminal_follow_probe.py --binary target/debug/baton`. It opens a split shell, hides the split at 80x20, moves the thread, restores the split, and reads the new directory from the restarted shell.

For the CLI surface, run `cargo test --test move_cli`; it covers JSON, newest-thread fallback, open work, missing thread/path, non-directory, and human output.

## Gotchas
- macOS canonicalizes `/var` to `/private/var`; compare canonical paths in tests and probes.
- The old git index belongs to the old working tree. Moving the thread does not copy or rewrite it.
- A terminal is restarted only when its directory matches the old thread cwd. A project terminal with its own directory is left alone.
- A draft thread has no store row, so its move cannot clear sessions.
- The TUI refuses a move while a turn or orchestration is live; the completion list is a convenience, not a replacement for the path check.
- After a paused send names a missing folder, `/move <path>` is the recovery path; clear the composer first (ctrl+u) if the kept prompt is still in it, and note ctrl+u drops that prompt.
