# Extension check outcomes and Tasks merges

## Sub-features

- `extension/src/workspace/checksModel.ts` classifies one check by its provider-neutral state before looking at the raw `gh` bucket. Failed states are `failure`, `failed`, `error`, `startup_failure`, `timed_out`, `cancelled`, `canceled`, `canceling`, and `stale`. Passed states are `success`, `succeeded`, `passed`, and `skipped`. Neutral states are `neutral`, `completed`, and `manual`. Pending states are `pending`, `queued`, `in_progress`, `running`, `requested`, `waiting`, `waiting_for_callback`, `waiting_for_resource`, `preparing`, `created`, `scheduled`, and `expected`. `action_required` gets its own `action` tone and `Action required` label, and `skipped` counts as passing.
- `summarizeChecks` returns total, passed, failed, cancelled, actionRequired, pending, and neutral counts. The Checks header renders `N checks`, `N passing`, `N failing`, `N cancelled`, `N action required`, `N pending`, and `N unresolved` with `data-check-count` attributes.
- `overallChecksTone` ranks failing first, then pending or action required, then cancelled, then passing, and returns null when every row is unresolved. The Checks tab dot carries `data-checks-dot`.
- `checkStatusLabel` maps states to their pill text: `Passed`, `Skipped`, `Failed`, `Timed out`, `Stale`, `Cancelled`, `Action required`, `Neutral`, `Queued`, `In progress`, `Pending`, or the sanitized raw state when unknown. Rows carry `data-check-status` tone and a `.checks__pill`.
- The Tasks PR table uses the same provider-neutral labels, with an amber `Action required` state and merge labels such as `Checks failed`, `Checks pending`, `Action required`, `Cancelled`, and `Checks must pass`. A GitLab row with no pipeline field reports `Required` checks and `Checks must pass` when CI blocks merge instead of claiming the checks failed.

## How to get to it (user POV)

Open a thread with a pull request or merge request. Open the right panel Checks tab to read the summary counts, the per-row tone and pill, and the tab dot. Open the Tasks section's PRs tab to read the PR table's checks and merge columns.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e checks block opens the Checks tab, asserts the PR title and `CI / Build`, reads `data-check-count` for total 8, passed 3, failed 1, cancelled 1, action-required 1, pending 1, and neutral 1, checks the tone and pill for Passed, Skipped, Action required, Cancelled, Pending, Stale, and Neutral rows, and asserts the Checks tab dot is `fail`. The Tasks block asserts `#34` reads `Passing` and `Able to merge`, `#33` reads `Failing` and `Conflicts`, and `#35` reads `Action required` with `data-state="action_required"` and `data-state="checks_action_required"`. `BATON_E2E_CHECKS_SCREENSHOT` captures the tab at 1448x1018.

## Gotchas

- `gh pr checks` buckets `ACTION_REQUIRED` as fail and `STALE` as pending, so the state must win before the bucket.
- `skipped` counts as passing in the summary but keeps the `Skipped` pill.
- Cancelled stays out of the failing count, but the tab dot resolves cancelled as `fail` after pending or action required and before passing; a cancelled check never outranks a running or action-required one.
- An unknown state falls back to the bucket: `pass` to passed, `fail` or `cancel` to failed, `pending` to pending, `skipping` to passed, and anything else to neutral.
- The e2e fixture covers one check per tone; changing the fixture requires updating the summary counts in the same change.

## Proof

- `extension/tests/checks.test.ts`: `classifies states ahead of gh buckets, including action required and skipped`, `summarizes mixed check outcomes with Orca's check counts`, `gates queued follow-up edits and commit messages`, `formats GitHub auth summaries and push targets`, `gates pull request reviews and merges`.
- Packed Chrome e2e checks block and Tasks PR block.
