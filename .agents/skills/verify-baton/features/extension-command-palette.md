# Extension command palette and list polish

## Sub-features

- `extension/src/workspace/paletteModel.ts` holds the palette catalog: `PALETTE_GROUPS` (Thread actions, Turn, Panels, Browser, Workspace, Window), `PALETTE_COMMANDS` with the existing labels plus new destinations (open files, changes, checks, worktrees, usage, activity, agents, browser tabs, and a new browser tab), `paletteGroups` for fixed group order and catalog order inside a group, and `shortcutLabel` for the platform form (`Ctrl` becomes `Cmd` on macOS).
- The palette renders one `Command.Group` per group with a muted uppercase heading, a 14px Radix icon per command, and a `kbd` shortcut hint when the workspace binds a chord. Hover and keyboard selection share one background, and a bottom legend names `↑↓` Navigate, `Enter` Run, and `Esc` Close. Existing labels, `[cmdk-item]` selection, the `No commands found.` empty state, `Searching...`, `[data-palette-file]`, and `[data-palette-grep]` stay unchanged. Every command calls the same handler as the visible control.
- New palette commands open every right panel destination (`open-checks`, `open-worktrees`, `open-agents`), every workspace section (`open-files`, `open-changes`, `open-usage`, `open-activity`, `open-browser`), and a browser tab (`new-tab`). `data-palette-command="<id>"` names each row.
- The composer slash menu gives each row the matching icon, shares the accent hover and focus-visible treatment with the mention menu, and adds `/browser` and `/openbrowser`.
- The Settings navigation pills (General, Project, Accounts, OpenBrowser, Shortcuts) gain icons and a hover state. The Browser tab rows gain a globe icon, a subtle row hover, hover on row buttons, and hover on the select-all label and multi-select bar.
- Hover coverage closes the CSS pointer audit: sidebar collapse, section header buttons, disclosure summaries (commit, local import, quick commands, skills more), the Show more toggle, picker row buttons, undo and open rows, commit, review, diff note, terminal header, and multi-select bar buttons, worker chips, and the project submit button. Hover is a color, border, or background change only; no row changes geometry.
- Developer experience: `bun run test` now runs `bun run build && bun test tests` instead of a hand-maintained file list that had missed `goal-banner-dom.test.tsx`; `bun run check` runs typecheck, lint, and tests; `bun run e2e:headful` runs the packed e2e in a headful window.

## How to get to it (user POV)

Press Ctrl+K or Cmd+K. The palette shows grouped commands with icons and shortcut hints; type to filter, Enter runs, Escape closes. Type `/` in the composer to see the icon-led slash menu, and open Settings to see the icon pills.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e opens the palette with Ctrl+K and asserts the six group headings, at least 25 palette item icons, and the sidebar shortcut hint (`Ctrl+B` or `Cmd+B`); it then keeps the existing toggle-sidebar, empty-state, and Escape steps, runs `open checks` and `open terminal` from the palette to prove the new right panel destinations, and finishes with the existing file and content search steps. `BATON_E2E_PALETTE_SCREENSHOT` captures the open palette.

## Gotchas

- The first command group is `Thread actions`, not `Threads`, because the thread results group below it already uses `Threads`.
- Shortcut hints read `navigator.platform`: macOS shows `Cmd`, other platforms show `Ctrl`. Alt chords are not rewritten because the workspace matches them on `event.code`.
- Icons are decorative (`aria-hidden`) and every control keeps its text label or `aria-label`; no e2e selector changed.
- Hover rules never change padding, margin, or border width, so rows do not shift under the pointer. The disclosure summaries use a spread `box-shadow` fill instead of padding.
