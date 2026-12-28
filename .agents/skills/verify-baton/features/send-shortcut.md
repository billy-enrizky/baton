# Composer send shortcut

## Sub-features
- `/settings` has a `send shortcut` row with four values: `enter` (default), `ctrl-enter`, `shift-enter`, and `ctrl-enter-multiline`. Enter applies it to `config.json` `sendShortcut` and to the live composer at once.
- Under `enter`, a plain Enter sends; Shift+Enter or Alt+Enter adds a newline.
- Under `ctrl-enter`, a plain Enter adds a newline and Ctrl+Enter (or Cmd+Enter) sends.
- Under `shift-enter`, a plain Enter adds a newline and Shift+Enter sends; Ctrl+Enter still sends.
- Under `ctrl-enter-multiline`, a plain Enter sends a one-line draft and adds a newline once the draft contains a line break; Ctrl+Enter sends after a break.
- Ctrl+Enter sends in every mode, Alt+Enter and Ctrl+Shift+Enter (and Ctrl+J) always add a newline, and a plain Enter with the completion list open accepts the highlighted row instead of sending; a send chord still sends while the list is open.
- Composer hints name the active send and newline chords (a running turn, a queued message, shell mode, and the queue notice all read the configured chord).
- `mod-enter` and `mod-enter-multiline` in `config.json` are accepted aliases for `ctrl-enter` and `ctrl-enter-multiline`; an unknown value or unreadable config falls back to `enter`.

## How to get to it (user POV)
Start `baton`, type `/settings`, press Down to `send shortcut`, press Right to pick a value, and press Enter to apply. Escape closes the picker. Type a prompt and press Enter or the chord; while a turn runs, the hint line under the composer names the chord that steers it.

The same value can be written ahead of time in `$BATON_HOME/config.json`:

```json
{ "sendShortcut": "ctrl-enter-multiline" }
```

## Driving it with the PTY harness
```sh
.agents/skills/verify-baton/scripts/send_shortcut_probe.py --binary target/debug/baton
```

The probe starts four isolated TUIs with a fake Codex app server and checks 31 assertions:

- A default `enter` TUI opens `/settings`, moves to `send shortcut`, previews `ctrl-enter`, applies it, sees the notice `send shortcut set to ctrl-enter`, and reads `sendShortcut: "ctrl-enter"` back from `config.json`.
- In that live `ctrl-enter` session, a plain Enter adds a newline and starts no turn, Ctrl+Enter sends the two-line draft and the fake logs `hello\nworld`, the transcript shows the prompt, the running hint names `ctrl+enter` and `shift+enter`, and a plain Enter on `/he` still accepts the `/help` completion without starting a turn.
- A `ctrl-enter-multiline` TUI sends a one-line prompt on plain Enter, then a two-line draft needs Ctrl+Enter and the fake logs `two\nthree`.
- A `shift-enter` TUI adds a newline on plain Enter, sends on Shift+Enter, and names `shift+enter` in the running hint.
- A default TUI still sends on plain Enter and names `enter` in the running hint.

Run it against the installed release as the negative control: the old binary must fail the settings row and chord checks.

## Gotchas
- Ctrl+Enter arrives as the kitty CSI-u chord (`CSI 13;5u`) and Shift+Enter as `CSI 13;2u`; Baton pushes the keyboard enhancement flags at startup, and a terminal that sends only plain Enter still has Shift+Enter and Alt+Enter as newline fallbacks.
- Suggestion acceptance runs before the send shortcut for a plain Enter, in every mode. A send chord (Ctrl+Enter, or Shift+Enter under `shift-enter`) bypasses the completion list and sends.
- The send shortcut does not change question-answer submission: question answers keep their own Enter and Shift+Enter rules.
- `/settings` writes through the per-home config lease, so an unrelated config key survives the change.
