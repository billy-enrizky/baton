# Keymap

## Sub-features
- `/keymap` lists the three rebindable global actions with their live bindings
- Enter starts key capture; `ctrl+<letter>` binds it and Esc cancels
- Bindings are limited to Ctrl plus a letter; fixed shortcuts such as Ctrl+C and Ctrl+G are refused
- The three actions cannot share a key, but their defaults may be swapped
- A saved rebind updates the live handler and the transcript diff hint
- `open_terminal` opens the secondary shell when no pane exists and focuses an existing pane instead of replacing it; Ctrl+B is the default
- An older config that already binds Ctrl+B to expand diffs or the palette keeps that binding; unset `open_terminal` moves to the first free default letter
- If the terminal cannot fit beside the transcript, the action opens it full screen instead of focusing a hidden pane
- The action is ignored while a review, activity, or orchestration report covers the screen

## How to get to it (user POV)
Type `/keymap`, move with Up and Down, press Enter, then press `ctrl+<letter>`.

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command /keymap \
  --after-escape \
  --expect "keymap |" \
  --expect "expand or collapse long diffs | ctrl+t" \
  --expect "open the command palette | ctrl+k" \
  --expect "open or focus the terminal pane | ctrl+b" \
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

The focused slash probe opens `/keymap`, captures Ctrl+X for `expand_diffs`, checks the notice, and checks that the saved `config.json` still has the settings written earlier. An older config that binds `expand_diffs` to Ctrl+B is checked with Ctrl+E, which proves `open_terminal` moved to the free default.

## Gotchas
- Only Ctrl plus a letter is accepted; Alt combinations are reserved for the pane shortcuts.
- A malformed or conflicting `keymap` map falls back to the defaults and is shown in the picker; it never blocks startup.
- The `/help` banner names the default Ctrl+T and points to `/keymap`; the live diff hint uses the saved binding.
