# Extension composer picker, profiles, and effort stepping

## Sub-features

- `extension/src/workspace/ComposerPicker.tsx` renders the single composer trigger (`data-action="open-composer-picker"`) with the harness, profile badge (`data-picker-trigger-profile`), model, and effort, and opens the popover (`data-composer-picker`). The popover holds harnesses (`data-picker-harness`), profiles (`data-picker-profile`), a searchable model list (`data-picker-model`), and effort levels (`data-picker-effort`). Profile rows show `signed out` or `cooling` and `codex: <name>` when the Codex profile differs. The search field takes focus; Arrow keys move, Enter picks, Escape and outside clicks close and return focus to the trigger.
- The four-step cascade happens inside one open popover: harness, then profile, then the profile-scoped model catalog, then the model-scoped effort levels. Choosing a profile persists `activeProfiles.<harness>`, reloads models for that profile, and keeps the popover open. Choosing a model keeps the popover open when it offers effort levels so effort can be chosen next, and closes it when it does not. Choosing effort closes the popover.
- Settings Accounts shows one row per provider with `select[name="profile-<provider>"]` and a `Use profile` action (`data-action="use-profile"`); it persists `activeProfiles.<provider>` and shows a `data-profile-message` notice. `data-profile-provider` and `data-profile-active` mark each row.
- `extension/src/workspace/composer.ts` scopes remembered selection per provider and profile (`composerSelectionKey`), resolves the model and effort after a harness, profile, thread, or catalog change (`resolveComposerSelection`, `effortsForModel`), keeps a configured current model selectable when the catalog omits it, and orders efforts for stepping (`orderedComposerEfforts`: `default` first, ranked levels weak to strong).
- With the prompt box focused, Shift+Up and Shift+Down step effort levels (`stepComposerEffort`). A step at a boundary is consumed without inventing a level or moving the text selection. The shortcut is skipped when fewer than two stops exist, when the current value is unlisted, during IME composition, while a mention or slash menu is open, or with extra modifiers. A chosen effort persists through `thread-config`.

## How to get to it (user POV)

Open the composer trigger at the bottom right, pick a harness, a profile, a model, and an effort. Or open Settings, Accounts, choose a profile in the provider's select, and press Use profile. Or focus the prompt box and press Shift+Up or Shift+Down to step effort without leaving the keyboard.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e opens the composer picker, switches harness to codex, reads the model catalog, asserts the thread row persisted `current_provider` and `current_model`, selects a model and asserts it persisted, switches harness away and back and asserts the remembered model returns, then runs the four-step cascade: `[data-picker-profile="ergo"]`, models narrow to the ergo catalog, `[data-picker-model="sample/flash-fixture"]` narrows efforts, `[data-picker-effort="medium"]` closes the popover, the trigger reports codex, ergo, sample/flash-fixture, medium and the profile badge `ergo`, and `config.json` has `activeProfiles.codex === "ergo"`. The next block focuses the prompt box, fills two lines with the caret at the end, presses Shift+ArrowUp and checks effort becomes `medium` with the text selection unchanged, then steps down to `low`, `default`, and back up. The Settings block selects `work` on `select[name="profile-codex"]`, clicks Use profile, and asserts `activeProfiles.codex === "work"` and the confirmation message.

## Gotchas

- The popover stays open after model selection when the model offers effort levels; selecting a model with no effort levels closes it.
- The current configured model stays selectable even when the host catalog omits it.
- Boundary effort steps are consumed with `preventDefault` but do not change the selection or write a synthetic level.
- A profile switch reloads the profile's model catalog and may change the thread's model and effort; do not close the popover mid-cascade.
- A cooling or signed-out profile is marked in the row; the host still decides whether a switch is allowed.
- Focus returns to the trigger after Escape or effort selection.

## Proof

- `extension/tests/composer.test.ts`: model/effort selection and remembered per-profile keys, trigger labels, `default` sentinel handling, `steps through effort levels with default leading`, `consumes the key at a boundary without inventing a level`, `orders reported levels weak to strong with default leading`, `leaves text selection alone when there is no effort stop to step`.
- `extension/tests/profiles.test.ts`: Codex profile naming and switch messages.
- Packed Chrome e2e harness/model persistence, four-step cascade, Shift+Up/Down, and Settings profile switch blocks.
