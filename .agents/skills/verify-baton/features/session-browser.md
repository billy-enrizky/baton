# Session browser

## Sub-features
- `/sessions` and `/resume` with no argument open the stored session browser.
- The browser reads `Sessions: N` and shows two filter rows: `directory: [this directory] all` and `status: [active] archived`.
- Tab and Shift+Tab move the filter focus. Left and Right change the focused value. Up and Down move the row selection. Enter opens the selected thread; an archived thread is restored first. `i` opens the unimported native session picker. Esc closes.
- The directory scope lists threads whose stored cwd matches the active thread cwd, including its canonical path. The all scope lists every stored thread.
- The active status hides archived threads. The archived status lists only archived threads and restores one on Enter.
- The row shows the project name when the all scope is active, and the last turn status in every scope. Pinned and snoozed suffixes are kept. At narrow widths the directory row compacts to `dir: [this] all`.
- A provider argument still opens the native import picker: `/sessions codex` or `/resume antigravity`.

## How to get to it (user POV)
Type `/sessions` or `/resume`. The browser opens on the current directory and active threads. Press Tab until the directory row is focused, then Right to switch to all. Press Tab again to focus status and Right to show archived sessions. Enter opens the selected session.

## Driving it with verify-baton
```sh
cargo test --locked --lib session_browser
cargo test --locked --lib every_remaining_picker
cargo test --locked --lib every_slash_command_has_choices
uv run --no-project python .agents/skills/verify-baton/scripts/slash_sweep.py --binary target/debug/baton --fresh --only /sessions
uv run --no-project python .agents/skills/verify-baton/scripts/slash_sweep.py --binary target/debug/baton --fresh --only /resume
uv run --no-project python .agents/skills/verify-baton/scripts/sessions_picker_probe.py --binary target/debug/baton
```

`session_browser_separates_directory_and_archive_status` seeds active and archived threads in two directories and walks all four filter combinations. `session_browser_enter_restores_an_archived_thread` proves Enter clears the archive marker and opens the thread. `session_browser_i_opens_the_local_import_picker` proves the import handoff. The real PTY probe opens `/resume` and `/sessions`, walks all four filter combinations, presses `i`, imports all six providers, archives the last imported thread, and restores it from the archived filter. It sets `BATON_TEST_NO_AUTO_IMPORT=1` so the native picker still has rows.

## Gotchas
- The browser reads the store on every filter change, so a thread opened or archived in another window appears the next time the filter changes.
- Enter on an archived thread uses the same explicit-open path as `/open`; the notice reads `opened <title>, unarchived`.
- A provider argument is the native import path. Without it, the browser never scans the harness homes. `i` is the no-provider native import path.
- Run the two slash checks with `--fresh`. The shared sequential sweep can drop a repeated Escape under load and send the next command into the previous picker; the fresh run proves each command from its own TUI.
- The all scope can list threads from a deleted directory; the row falls back to `-` when the stored cwd has no file name.
