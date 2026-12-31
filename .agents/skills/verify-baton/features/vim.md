# Vim composer mode

## Sub-features
- `vimMode` (`config.json` or `/settings` `vim composer mode`) starts the composer in normal mode; the composer block title shows ` NORMAL ` or ` INSERT ` and no title appears with Vim off
- Plain Esc in insert mode enters normal and steps the caret left one character inside the line; Esc in normal falls through to the composer Esc (clear a non-empty draft, or prime rewind on an empty one)
- `i` and `a` return to insert at the caret or after it; a send returns the empty composer to insert
- Normal mode takes counts 1 to 9 (capped at 9999), `h`, `l`, `0`, `$`, `w`, `b`, `x` (delete up to the line end), `~` (toggle case, never across a newline), and one-step `u`
- Unknown plain keys are swallowed; Enter, Tab, PageUp, PageDown, and Ctrl chords keep their composer actions
- `toggle_vim_mode` is the eighth `/keymap` action, unbound by default (`-`); binding it flips the mode live and prints `vim composer mode on; esc enters normal, i or a inserts` or `vim composer mode off`
- `/settings` `vim composer mode` toggles and saves `vimMode` (`off` or `on`) with the hint `esc enters normal; i or a inserts`

## How to get to it (user POV)
Set `"vimMode": true` in `$BATON_HOME/config.json`, pick `vim composer mode` in `/settings`, or bind `toggle_vim_mode` in `/keymap` and press it. Type in insert mode, press Esc to enter normal and edit with Vim keys, then `i` to type again. Enter still sends and commands still run from normal mode.

## Driving it with the PTY/CLI harness
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/vim_normal_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe seeds an isolated home with `{"vimMode": true, "keymap": {"toggle_vim_mode": "ctrl+x"}}` and starts the real TUI against a temp repo. It proves: ` NORMAL ` at startup with no ` INSERT ` title, `zqz` inserts nothing in normal mode, `i` enters insert and typing `hello world` reaches the draft, Esc returns to normal with the draft kept, `0~` gives `Hello world`, `3l~` gives `HelLo world`, `x` gives `Helo world`, `u` restores `HelLo world`, `2~` gives `HellO world`, Esc in normal clears the composer with `composer cleared` and stays normal, `i`, `/status`, Esc, Enter runs `/status` from normal and returns ` INSERT `, Ctrl+X toggles off (notice, no mode title) and on (notice, ` NORMAL `), and five Down presses select `❯ vim composer mode: on` in `/settings` where Left then Enter shows `vim composer mode off; the composer types directly` and writes `vimMode: false`.

## Gotchas
- The probe records `provenance` (binary version and commit) in `summary.json`; use a binary built from the branch or merged main under test, not an installed release.
- `toggle_vim_mode` has no default chord, so a probe that wants it must write `keymap.toggle_vim_mode`.
- The block title is the only mode indicator; with Vim off there is no ` NORMAL ` or ` INSERT ` title.
