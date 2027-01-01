# Extension settings saves

## Sub-features

- `extension/src/workspace/settingsSave.ts` owns the Settings page writes with one explicit keyed lifecycle. Git identity settings (`GitSettingsValues`: name, email, default branch) are keyed by repository cwd and own a load and a save; the Current project and Agent launch defaults forms (`FormSaveState`) each own one keyed save.
- Every surface has one current request and the newest request id settles it (a cwd switch can start a new load while the previous host call is still unresolved): a repeat click while a save is working is dropped (`beginGitSave` and `beginFormSave` return `null`), and a stale completion for an older request id changes nothing.
- Git settings load for the cwd on screen: a repeat ask for the cwd the state already describes is dropped, a cwd switch supersedes an in-flight load, and a reply for another cwd never paints the form, the saved notice, or the failure.
- A failed load or save shows its error inline with Try again, never the workspace banner: a transport failure reads `Baton Helper is not responding.` and a host error keeps its own message; Try again replays the exact failed payload (`GitSettingsFailure` `{ channel: "save", message, payload }`). A host `Not a git repository.` reply is `unavailable` with no retry (`isGitNotRepositoryError`), and a successful save shows the saved notice only after the current save lands.
- Editing a field clears that form's saved notice and save failure; fields are disabled while their save is in flight, and every busy button shows a spinner, `aria-busy`, and disabled.
- A git cwd switch resets the git surface (`resetGitSettings`) while keeping `seq` monotonic, so a late reply cannot settle the next cwd's request; the cwd effect resets while `workspaceReady` is false so a reconnect reloads the cwd on screen. A project switch clears the form save's saved notice and failure (`resetFormSave`) but preserves its pending save and `seq`, so the in-flight save stays busy and its own reply still settles that request.
- The packed e2e covers the held save, stale reply, other-cwd, not-a-repository, and form-save races; `BATON_E2E_SETTINGS_RACE_SCREENSHOT` captures the inline failure at 1448x1018.
- The formal gate `extension-settings-save-state-machine` models the same transitions and invariants; the statechart evidence lives under `local_docs/verification/evidence/extension-settings-save-statechart-20260101/`.

## How to get to it (user POV)

Open Settings. The Git section loads the repository's identity settings; while it loads the fields are read-only, and a folder that is not a git repository says `Not a git repository.` with no retry. Change a value and Save: the button shows a spinner and the fields stay locked until the reply. If the helper times out, the inline failure appears with Try again, and Try again sends the same values again. Switch to another repository while a save is in flight and the old reply paints nothing. The Current project and Agent launch defaults forms behave the same way.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_E2E_SETTINGS_RACE_SCREENSHOT=/tmp/settings-race.png BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e holds one git save through a `chrome.runtime.sendMessage` gate: it asserts the spinner, disabled inputs, dropped repeat click, timeout to the inline failure, and Try again replaying the identical payload (the e2e writes `Fresh Name` to `git config --local user.name`). It also holds a load for a second repository and a plain folder (stale load reply never paints; `Not a git repository.` has no retry) and holds the project and launch saves (disabled fields, inline failure, identical retry, an edit clearing the saved notice).

## Gotchas

- `isGitNotRepositoryError` matches `/not a git repository/i`; every other error is a retryable failure.
- `gitSettings.state` is keyed by the trimmed cwd; the reset effect is keyed on `workspaceReady` as well as the cwd so a reconnect reloads the same cwd while `seq` stays monotonic.
- Unit proof: `extension/tests/settingsSave.test.ts` (22 tests / 94 expects) drives `beginGitLoad`, `retryGitLoad`, `isGitRequestCurrent`, `gitLoadDone`, `gitLoadUnavailable`, `gitLoadFailed`, `beginGitSave`, `retryGitSave`, `gitSaveDone`, `gitSaveFailed`, `editGitSettings`, `resetGitSettings`, `gitSettingsView`, and the `FormSaveState` helpers.
