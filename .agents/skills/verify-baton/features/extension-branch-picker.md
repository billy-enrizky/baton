# Extension composer branch picker

## Sub-features

- `extension/src/workspace/branchModel.ts` holds the pure branch model. `branchNameValid` applies git ref-name rules: a name must be non-empty, at most 200 characters, not `@` or `HEAD`, and must not start with `-` or `/`, end with `/` or `.`, contain whitespace, `~^:?*[\\`, control characters, `..`, or `@{`, or contain empty, dot-led, space-padded, or `.lock` path components. `branchRows` ranks the current branch first, then exact, prefix, contains, and the remaining local rows, hides remote copies whose local name already exists, caps the list at 50 rows, and appends a `Create branch <name> from <current>` row only for a new valid name.
- `branchBlockers` mirrors Orca's workspace picker: a running turn blocks every row; unreadable status, a merge/rebase/cherry-pick/bisect operation, or conflicts block every row; a dirty worktree blocks checked-out switches but still offers a branch from HEAD (`dirtyOnly: true`). `branchRowBlocked` returns false for the current row, true for every row while busy, and otherwise the blocker result.
- `extension/src/workspace/BranchChip.tsx` renders the chip beside the permission chip. It opens a searchable menu (`data-branch-menu`, `data-branch-search`) that takes focus, supports Arrow keys, Enter, and Escape, draws a create row (`data-action="create-branch"`) and local or remote rows (`data-branch-option`), offers `Copy branch name` on the current row without closing the menu, shows a blocked reason and a reserved hint for switch errors, and returns focus to the chip after a switch.
- Switching runs the host `git-switch-branch` command and writes a `git.switch` audit row. A matching remote branch creates a tracking branch; a new name creates a branch at HEAD. The turn notice reads `Created branch <name>.` or `Switched to branch <name>.` (`branchSwitchNotice`).

## How to get to it (user POV)

Open a thread and click the Branch chip beside the permission chip. The chip shows the current branch. Type to filter, press Enter or click a row to switch, or type a new valid name to see `Create branch <name> from <current>` and create it. `Copy branch name` copies the current name and keeps the menu open. Escape closes the menu and returns focus to the chip.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e branch picker block reads the real branch into `[data-branch-chip] .branch-chip__label`, opens the menu, asserts the search field has focus, fills `feature/e2e-branch`, asserts the Create branch row names the current branch, clicks it, checks the `Created branch feature/e2e-branch.` notice and the real `git branch --show-current`, opens the menu again, picks the original branch, checks the `Switched to branch <name>.` notice and the real branch, and proves `git.switch` audit rows exist. `BATON_E2E_BRANCH_SCREENSHOT` captures the open menu at 1448x1018.

## Gotchas

- A branch name must pass git ref-name rules; `@`, `HEAD`, a leading `-` or `/`, a trailing `/` or `.`, `..`, `@{`, whitespace, `~^:?*[\\`, control characters, empty components, dot-led components, and `.lock` suffixes are refused.
- An existing local branch, a remote local name, or the current branch never produces a create row.
- Remote copies whose local name already exists are hidden from the remote group.
- Copy branch name keeps the menu open; switching closes it and returns focus.
- Switch is blocked while a turn runs, while the checkout status is unreadable, during a merge/rebase/cherry-pick/bisect, or with conflicts. A dirty worktree blocks checked-out switches but still offers a branch from HEAD.

## Proof

- `extension/tests/branchModel.test.ts`: `validates branch names with the Orca picker rules`, `lists local rows, hides remote copies, and offers create only for new valid names`, `ranks exact then prefix then contains after the current row`, `carries committed times onto local and remote rows`, `mirrors the Orca blockers for turns, status, conflicts, and dirty worktrees`, `states a switch and a creation in plain language`.
- `extension/tests/branch-chip-dom.test.tsx`: `opens, filters, and selects a new branch name`, `selects a local branch from the list and treats the current row as a close`, `shows the blocked reason and disables branch rows while a turn runs`, `shows a switch error in the reserved hint and announces it`, `shows a dirty blocker but still offers a branch from HEAD`, `copies the current branch name without closing the menu`, `shows relative committed time on other local rows`.
- Packed Chrome e2e branch picker block.
