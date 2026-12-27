# Browser tab management

## Sub-features

- The Browser surface lists every tab in the profile from the `tabs` permission (title, origin, pinned, muted, discarded state) and writes one `tab-metadata-read` audit row per read. Reading page content still needs the per-origin grant.
- Create: `New tab` calls `chrome.tabs.create({})` through the broker (`new_tab`), and the URL row opens an http or https URL or a web search (`open_url`, `open_search`). Bare hosts get https, and script, data, file, and other schemes are refused before the host RPC.
- Modify: pin, mute, reload, discard, duplicate, move to a new window, and group with same origin keep their broker kinds. `Change URL` (`update_tab`) normalizes the typed URL to http or https and navigates the tab; the undo navigates back to the previous URL.
- Switch: clicking a tab title or choosing `Switch to tab` (`focus_tab`) activates the tab and focuses its window; the undo reactivates the previously active tab in that window.
- Rename: `Rename` (`rename_tab`) opens an inline name field. A name is trimmed, must be non-empty and at most 120 characters, and needs the tab origin's host grant: the row's `Allow and rename` button requests the grant first. The broker then runs `chrome.scripting.executeScript` to set `document.title`, and the undo restores the previous title while the origin is still granted. Without the grant the action refuses with `Grant <origin> to rename this tab` and changes nothing.
- Delete: `Close` uses the existing two-step row confirmation (`close_tab`). A checkbox per row selects tabs and `Close selected` opens a preview that names the count, the window or windows, and up to three titles before `Confirm close` sends `close_tabs` with `approved: true`. The host refuses a `close_tab`, `close_tabs`, or `close_tabs_matching` without approval (`approval_required`). Nothing closes before the confirmation, and a tab that vanished in between surfaces the Chrome error instead of an undo row.
- Undo: every action returns an undo. `new_tab` closes the tab only when it is still a new-tab page or the URL it opened. Closed tabs restore through `chrome.sessions.restore` when the optional `sessions` permission is granted, and otherwise reopen by URL with a note that names the fallback. Closed windows restore as windows.
- `extension/src/workspace/browser.ts` holds `normalizeTabUrl`, `newTab`, `closeTabs`, `focusTab`, `updateTabUrl`, `renameTab`, `undoClosedUrls`, and the new `undoTabAction` branches. `extension/src/workspace/App.tsx` holds the row actions, the selection state, the inline editors, and the undo bar. `src/serve.rs` allowlists the new tab-action kinds and requires approval for every close kind.

## How to get to it (user POV)

Open the extension, pick a project, then open Browser from the app rail. `Read tabs` lists every tab. `New tab` creates one; the undo bar offers Undo. Click a tab title to switch to that tab; Undo returns. Pick `Change URL` from a row's More menu, type a new address, press Go, and Undo to go back. Pick `Rename`, type a name, Save (Allow and rename first on a new origin), and Undo to restore the old title. Tick two rows, press `Close selected`, read the preview, press `Confirm close`, and Undo to bring both back.

## Driving it in real Chrome

```sh
cd extension
bun run test -- tabManagement
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
bun run tests/e2e/tab-management.headful.ts
BATON_TAB_SCREENSHOT_DIR=/tmp/tab-shots bun run tests/e2e/tab-management.headful.ts
```

The packed e2e block creates a tab and undoes the close, switches to a fixture tab and undoes, changes the fixture URL and undoes back, renames the fixture tab and undoes the title, then selects two fixture tabs, checks the preview names the count and window, checks nothing closed before confirmation, confirms, and undoes the restore. `tests/e2e/tab-management.headful.ts` loads the installed extension directory itself (the path that hashes to `agkhhihjjmlipdanapcnbkcfmoofphoe`), opens `chrome-extension://agkhhihjjmlipdanapcnbkcfmoofphoe/workspace.html` in a headful Chromium window, and repeats list, create, switch, change URL, rename refusal, close, close selected, and every undo with the shipped manifest. `BATON_TAB_SCREENSHOT_DIR` saves the tab list, the rename grant gate, and the close preview. The shipped manifest keeps loopback host permission optional, so that run proves the rename grant gate refuses without a grant; the packed headful run proves the granted rename path.

## Gotchas

- Chrome has no tab title API. Rename sets `document.title` through `chrome.scripting.executeScript`, so it needs the origin grant and does not survive a reload of the page.
- The `tabs` permission only covers metadata. `chrome.tabs.create`, `remove`, `update`, and `query` work without host permissions, while `executeScript` and tab snapshots do not.
- `close_tabs` is not idempotent across a vanished tab: Chrome rejects the whole `remove` call when any id is missing, so the broker records no undo and the error stays in the workspace.
- Undo runs through the broker's `tab-action-undo` record; the host verifies the action id and the grant before the extension runs the compensating Chrome call.
