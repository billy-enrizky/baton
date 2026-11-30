# Keymap

## Sub-features
- `/keymap` lists the two rebindable global actions with their live bindings
- Enter starts key capture; `ctrl+<letter>` binds it and Esc cancels
- Bindings are limited to Ctrl plus a letter; fixed shortcuts such as Ctrl+C and Ctrl+G are refused
- The two actions cannot share a key, but their defaults may be swapped
- A saved rebind updates the live handler and the transcript diff hint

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
  --evidence-dir local_docs/verification/evidence
```

The focused slash probe opens `/keymap`, captures Ctrl+X for `expand_diffs`, checks the notice, and checks that the saved `config.json` still has the settings written earlier.

## Gotchas
- Only Ctrl plus a letter is accepted; Alt combinations are reserved for the pane shortcuts.
- A malformed or conflicting `keymap` map falls back to the defaults and is shown in the picker; it never blocks startup.
- The `/help` banner names the default Ctrl+T and points to `/keymap`; the live diff hint uses the saved binding.
