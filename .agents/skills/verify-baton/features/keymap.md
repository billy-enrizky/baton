# Keymap

## Sub-features
- `/keymap` lists the eight rebindable global actions with their live bindings
- Enter starts key capture; `ctrl+<letter>` binds it and Esc cancels
- Bindings are Ctrl plus one ASCII or Unicode alphabetic letter; fixed ASCII shortcuts such as Ctrl+C and Ctrl+G stay refused, and case folds so `ctrl+В` is stored and matched as `ctrl+в`
- On a terminal that reports Kitty CSI u key events, a non-Latin layout character reaches a configured binding; the legacy ASCII control byte still matches its ASCII letter
- The eight actions cannot share a key, but their defaults may be swapped
- The navigation actions open the model picker (Ctrl+P), the harness switch picker (Ctrl+E), the thread picker (Ctrl+R), and a new thread (Ctrl+N)
- An unconfigured default moves to a free letter when a configured binding takes its key, so adding an action does not break an older config
- A saved rebind updates the live handler and the transcript diff hint
- `open_terminal` opens the secondary shell when no pane exists and focuses an existing pane instead of replacing it; Ctrl+B is the default
- An older config that already binds Ctrl+B to expand diffs or the palette keeps that binding; unset `open_terminal` moves to the first free default letter
- If the terminal cannot fit beside the transcript, the action opens it full screen instead of focusing a hidden pane
- The action is ignored while a review, activity, or orchestration report covers the screen
- The picker reads `Keymap: n/8`, uses two-space columns, and windows the rows around the selection on a short terminal
- The four navigation actions run the same command path as `/model`, `/switch`, `/threads`, and `/new`
- `toggle_vim_mode` starts unbound (`-`), flips the Vim composer mode live with `vim composer mode on; esc enters normal, i or a inserts` or `vim composer mode off`, and saves `keymap.toggle_vim_mode`

## How to get to it (user POV)
Type `/keymap`, move with Up and Down, press Enter, then press `ctrl+<letter>` (ASCII or Unicode).

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command /keymap \
  --after-escape \
  --expect "Keymap:" \
  --expect "expand or collapse long diffs  ctrl+t" \
  --expect "open the command palette  ctrl+k" \
  --expect "open or focus the terminal pane  ctrl+b" \
  --expect "open the model picker  ctrl+p" \
  --expect "open the harness switch picker  ctrl+e" \
  --expect "open the thread picker  ctrl+r" \
  --expect "start a new thread  ctrl+n" \
  --expect "toggle Vim composer mode  -" \
  --evidence-dir local_docs/verification/evidence
```

The terminal action has its own real-TUI runs against a seeded `terminal.shell`:

```sh
home=$(mktemp -d)
printf '%s' '{"terminal":{"shell":"/bin/cat"}}' > "$home/config.json"
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" \
  --key $'\x02' --key $'\x07' --expect "terminal closed"

printf '%s' '{"terminal":{"shell":"/bin/cat"},"keymap":{"open_terminal":"ctrl+x"}}' \
  > "$home/config.json"
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" \
  --key $'\x18' --key $'\x07' --expect "terminal closed"
```

The focused slash probe opens `/keymap`, captures Ctrl+X for `expand_diffs`, checks the notice, and checks that the saved `config.json` still has the settings written earlier. An older config that binds `expand_diffs` to Ctrl+B is checked with Ctrl+E, which proves `open_terminal` kept Ctrl+E and the later `open_switch` default moved to Ctrl+F.

The Unicode binding has its own real-TUI run. It loads `ctrl+в` into `keymap.command_palette`, requires both Ctrl+в and Ctrl+В to open the palette, requires Ctrl+K to stop opening it, opens `/keymap`, captures Ctrl+ф for `expand_diffs`, checks both bindings persist in `config.json`, and reuses Ctrl+в:

```sh
.agents/skills/verify-baton/scripts/unicode_keymap_probe.py \
  --binary target/debug/baton
```

The navigation bindings have their own real-TUI runs. Each one starts from a seeded thread, presses the default key, and requires the picker header:

```sh
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$cwd" \
  --command /status --key $'\x10' --after-escape --expect "Model:"
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$cwd" \
  --command /status --key $'\x05' --after-escape --expect "Switch harness"
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$cwd" \
  --command /status --key $'\x12' --after-escape --expect "threads | enter open"
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton --home "$home" --cwd "$cwd" \
  --command /status --key $'\x0e' --after-escape \
  --expect "new thread, unsaved until you send a message"
```

## Gotchas
- The keymap accepts Ctrl plus one ASCII or Unicode alphabetic letter. Fixed ASCII shortcuts such as Ctrl+C and Ctrl+G remain reserved, and Alt combinations are reserved for the pane shortcuts.
- A non-Latin layout character is matched from the reported logical character. Physical Ctrl+C and Ctrl+D base-layout fallback is a separate crossterm limitation; the fixed Ctrl+C interrupt path remains ASCII.
- A malformed or conflicting `keymap` map falls back to the defaults and is shown in the picker; it never blocks startup.
- The `/help` banner names the default Ctrl+T and points to `/keymap`; the live diff hint uses the saved binding.
