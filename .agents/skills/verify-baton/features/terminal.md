# Terminal pane

## What it is

`/term` opens an interactive terminal inside Baton. `crates/baton-core/src/terminal.rs` renders
one `PtySession` through a VT parser and encodes keystrokes back to the child.

## Sub-features

- `/term` starts `$SHELL`, or `/bin/sh` when it is unset, in the thread's
  project directory. `/term <command...>` runs that command instead.
- The pane owns every key while it is open, Ctrl+C included, so a shell sees
  its own interrupts instead of Baton arming a quit. Ctrl+G closes the pane and
  releases the child.
- Ctrl+G, not Ctrl+], because crossterm decodes the Ctrl+] byte as `Ctrl+5` and
  the Ctrl+\ byte as `Ctrl+4`. The chord has to be one the parser names
  correctly; the PTY probe proves the real binary closes on `0x07`.
- The pane keeps `TERMINAL_SCROLLBACK_LINES` (2,000) rows of history. Shift+PageUp and Shift+PageDown move ten rows, the mouse wheel moves three, and the offset is clamped to what actually exists.
- A keystroke or a paste returns the view to the live screen before writing, so input can never go to a child whose output is off screen. The header names the offset while the view is scrolled.
- Output is parsed by `vt100`, so colours, bold, underline, inverse, carriage
  returns, and cursor moves render as they would in a terminal. The grid is
  redrawn from the parser each frame. Every parser cell is sanitized in the
  render, copy selection, visible capture, and search paths, so a child cannot
  send a bidi override or invisible formatting character into the host terminal
  or the composer.
- F6 starts copy mode at the child's cursor. Arrows or hjkl move, PageUp and PageDown scroll, `v` sets or clears the anchor, `y` copies the selection (or the cursor line when nothing is anchored) through the shared clipboard bridge, and Esc cancels. Highlighting is reverse video over the selection, and the footer shows the row and column.
- Inside copy mode, `/` starts a case-sensitive search for older output. Typing narrows it, Enter finds the next older match and moves the view and cursor to it, `n` repeats, and Esc cancels. The footer shows the query, and leaving copy mode clears it.
- The search walks history offsets from the current view toward the oldest row and locates the match by cell, so a wide glyph does not shift the highlight. A miss leaves the view exactly where it was.
- The pane draws full screen, so it covers the composer's notice area. The footer carries the latest notice, which is how a copy confirmation is visible at all.
- Ctrl+Y carries the visible screen into the composer as a fenced block and closes the pane, so a failing command's output becomes the next prompt without copying through the terminal. Trailing blank rows are dropped, and an empty screen keeps the pane open with a notice.
- Pasted text goes to the child with CRLF and bare CR normalized to LF; other bytes stay unchanged. Mouse events stay with Baton.
- The child's exit is reported in the header (`terminal | exited 0`) and the
  pane stays open so its last output is readable until Ctrl+G.
- The event loop resizes the pty and the parser from the real terminal size
  every frame, so a resize reaches the child.
- The PTY reader wakes the event loop when it buffers new output or the child
  closes. The loop draws on input, a resize, or a pane change reported by
  `TerminalPane::pump`, and it coalesces sustained output into one frame every
  32 ms. A quiet child costs no frames and no 32 ms polling.
- If the pane falls behind and the pending output window overflows, the parser
  is reset rather than rendering a gap, and the header says the screen was
  reset.

## Beside the transcript

`/term --split [command...]` places the terminal in the secondary pane instead
of taking the whole screen, so the transcript and composer stay visible. The
secondary pane shows the terminal first, then a diff, then a secondary thread.

While the pane exists it owns every key, exactly like the full-screen pane, so
typing does not reach the composer. Ctrl+Y still carries the screen into the
composer and closes the pane, and Ctrl+G closes it and returns the keys.

The split needs room: the layout uses a horizontal split at 100 columns or
wider and a vertical split at 24 rows or taller. `/term --split` opens the
terminal full screen when neither fits and names the reason in the notice. A
resize that leaves no room drops terminal focus and says the pane is hidden;
widen the window and press Ctrl+B to return to it.

## Project terminal

A repository can supply a terminal command in its `baton.json`:

```json
{
  "terminal": {
    "shell": "npm",
    "args": ["run", "dev"],
    "cwd": ".",
    "env": { "NODE_ENV": "development" }
  }
}
```

A bare `/term` reads that section only after the whole file's SHA-256 matches the
separate terminal trust row. The first use shows `trust project terminal` with
the command, working directory, and environment names, never the values. `y` or
Enter records a `project_terminal_trust` row and a `project.terminal_trust`
audit event, then opens the pane; Esc cancels. A second `/term` opens directly
until `baton.json` changes. Setup trust is a different row, so approving the
terminal never approves `worktree.setup`. An explicit
`/term <command...>` always runs that command and does not read the project
section.

The file is read with the same symlink, regular-file, and 64 KiB checks as
`worktree.setup`. `terminal.shell` is required, the argument list is capped at
32 entries, the joined command is capped at 1,024 characters, and environment
names must be safe POSIX names. The trust prompt wraps the command. A malformed section
is reported instead of silently falling back, because a repository that asked
for a terminal should not appear to have no request.

### Verification

`TerminalPane::write_text` normalizes CRLF and bare CR to LF. `terminal::tests::pasted_crlf_arrives_as_lf_in_the_child` drives `stty raw` and `head` and checks the child receives `61 0a 62 0a`, not `0d`. `scripts/terminal_crlf_paste_probe.py` opens `/term` in the real TUI, enters raw mode, pastes `a\r\nb\r\n` through bracketed paste, forces a redraw, and passes only when the child prints `61 0a 62 0a` with no `0d` (5/5 at `f9e3c150` in `terminal-crlf-1797655900`).

```sh
cargo test --locked -p baton-core --lib reads_a_terminal_command_and_rejects_bad_shapes
cargo test --locked -p baton-tui --lib project_terminal_needs_trust_and_then_opens
uv run --no-project python .agents/skills/verify-baton/scripts/project_terminal_probe.py \
  --binary target/debug/baton
```

The probe writes a project `baton.json`, types `/term`, requires the trust
prompt and the command line, presses `y`, and requires `PROJECT_TERM_OK` from the
child before closing the pane.

## Configuration

The user config (`config.json` under the Baton home) can change what `/term`
launches. A bare `/term` uses `terminal.shell` and `terminal.args` when they are
set, and a configured agent is addressed by id, for example `/term lazygit`:

```json
{
  "terminal": {
    "shell": "/bin/zsh",
    "args": ["-l"],
    "cwd": ".",
    "env": { "EDITOR": "hx" },
    "agents": [
      {
        "id": "lazygit",
        "command": "lazygit",
        "args": [],
        "label": "Lazy git",
        "cwd": "subdir",
        "env": { "GIT_PAGER": "less -R" }
      }
    ]
  }
}
```

Agent ids are ASCII letters, digits, `_`, and `-`, starting with a letter or
digit. A program runs directly, never through a shell, and an id or command
with control characters is ignored. The shell and every agent share the same rules for `cwd` and `env`: a `cwd`
may be absolute or relative to the project directory and must exist, and a
relative path that is not a directory produces a notice instead of a pane.
`env` names keep the POSIX shape and a value containing a NUL is dropped. The completion list after `/term ` offers
every valid agent. A configured agent is launch-only: it renders in the pane,
and Baton keeps no protocol, thread, or model state for it.

## Proof

```sh
cargo test --locked -p baton-core --lib terminal:: -- --nocapture
cargo test --locked -p baton-core --lib pty:: -- --nocapture
```

Nineteen tests cover key encoding (plain, ctrl, alt, arrows, function keys, and
unencodable keys), rendering command output, refusing keys after exit, resizing
both sides, scrolling through history and back to live, clamping the offset to
available history, returning to live before a keystroke is written, capturing
the visible screen without trailing blank rows, the empty-screen capture, copy
mode bounds, selection order, the line fallback, search hitting an older match,
search missing without moving the view, search typing, clearing search when
copy mode ends, sanitizing parser cells, a quiet finished pane reporting no
change to the event loop, and a cleared output-loss warning requesting one
redraw. The resize test also proves an unchanged size reports no change. The
pty suite proves that the reader wakes a waiter when output arrives.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command "/term /bin/echo sweep-term" \
  --expect "terminal | exited 0" --expect "sweep-term"
```

The probe runs the real binary, requires the header and the child's output, and
closes the pane with Ctrl+G before quitting. Copy mode has its own end-to-end
run:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command "/term /bin/echo copy-me" \
  --key f6 --key up --key y \
  --expect "copied 1 line(s) from the terminal"
```

A configured shell and a configured agent each have a run against a seeded
home:

```sh
home=$(mktemp -d)
printf '%s' '{"terminal":{"agents":[{"id":"probe","command":"/bin/echo","args":["agent-ran"]}]}}' \
  > "$home/config.json"
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" \
  --command "/term probe" --expect "agent-ran" --expect "terminal | exited 0"
```

The split has its own run: `/term --split /bin/echo split-ran` must show both
the child's output and the composer in one screen.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command "/term --split /bin/echo split-ran" \
  --expect "split-ran" --expect "Ask anything"
```

A configured shell with a relative working directory and an environment value
has a run as well, with a project that contains that directory:

```sh
home=$(mktemp -d); project=$(mktemp -d); mkdir -p "$project/sub"
printf '%s' '{"terminal":{"shell":"/bin/sh","args":["-c","printf %s\\ in\\ %s \"$SHELL_ENV\" \"${PWD##*/}\""],"cwd":"sub","env":{"SHELL_ENV":"shell-env"}}}' \
  > "$home/config.json"
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$project" \
  --command "/term" --expect "shell-env in sub" --expect "terminal | exited 0"
```

The agent variant is the same run with an `agents` entry and `/term probe`:

```sh
home=$(mktemp -d); project=$(mktemp -d); mkdir -p "$project/sub"
printf '%s' '{"terminal":{"agents":[{"id":"probe","command":"/bin/sh","args":["-c","printf %s\\ in\\ %s \"$PROBE_ENV\" \"${PWD##*/}\""],"cwd":"sub","env":{"PROBE_ENV":"env-ran"}}]}}' \
  > "$home/config.json"
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$project" \
  --command "/term probe" --expect "env-ran in sub" --expect "terminal | exited 0"
```

Search has its own run as well:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command "/term /usr/bin/seq 1 200" \
  --key f6 --key / --key 1 --key 0 --key 0 --key enter \
  --expect "/100 | n next"
```

`scripts/slash_sweep.py` carries the same case, and closes `/term` with Ctrl+G
rather than Esc because Esc belongs to the child.

## Formal

```sh
local_docs/verification/terminal-pane-state-machine/run.sh
```

`terminal-pane-state-machine` models key ownership, close against the child, the
scroll offset, the typing-returns-live rule, the insert-closes-the-pane rule,
and focus returning to the composer. Six mutants must fail: a close that leaks
the child, a pane key that arms a quit, a scroll that passes the history bound,
a keystroke that keeps the old offset, an insert that leaves the pane open, and
a close that keeps the keys.

## What it does not do (yet)

- No split panes and no per-project command configuration.
- The arbitrary-CLI-agent row still needs a config-declared command.
