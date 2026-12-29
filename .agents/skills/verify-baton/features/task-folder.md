# Multi-repository task folders

## Sub-features
- `baton worktrees create <title> --repo <path>... [--branch <name>] [--json]` creates one task folder with one checkout per repository.
- `/worktree <title> --repo <path> [--repo <path>]... [--branch <name>]` creates the same folder and switches the thread into it.
- The branch defaults to `baton/<short-run>/<slug>` and is shared by every checkout.
- Every source repository must be clean, and the branch must not already exist in any of them.
- A repository path Git cannot read is left out of the plan and named with its reason in the marker (`skipped`), the CLI output, and the `/worktree` notice; a plan with no readable repository fails without creating a folder.
- A partial create rolls back every checkout and branch it created, then removes the marker and folder.
- A `creating` marker lets `baton worktrees --clean --force` finish an interrupted removal.
- `baton worktrees` lists a task folder as one entry with its shared branch and combined dirty/merged state.
- `baton worktrees --clean` removes a clean, merged task folder atomically; a dirty or unmerged folder needs `--force`.
- Cleanup keeps a checkout whose untracked files are hidden by `status.showUntrackedFiles=no`, whose same-size edit is hidden by `core.checkStat=minimal` with `core.trustctime=false`, and whose tracked edit is hidden by `assume-unchanged` or `skip-worktree` in the checkout or an initialized submodule; the managed listing marks a hidden tracked edit dirty, `--clean` skips it with `dirty`, an unforced removal that still encounters a hidden file refuses with `git worktree remove failed`, and a submodule hidden tracked edit refuses with `worktree cleanup refused: submodule <path> has tracked edits hidden from git status`. The scan runs before teardown and again before removal, compares content with and without clean filters, the executable bit under `core.fileMode`, and symlink link text, bounds 32 MiB of retained flagged paths and 32 MiB of hashed content (500 present files in a submodule), and fails closed when it cannot prove the checkout clean.

## How to get to it (user POV)
Type `/worktree Cross repo --repo ../api --repo ../web`, or run `baton worktrees create "Cross repo" --repo ../api --repo ../web`.

## Driving it with the PTY/CLI harness
```sh
root=$(mktemp -d)
for name in api web; do
  git -C "$root" init -q "$name"
  git -C "$root/$name" -c user.email=test@test -c user.name=test commit -q --allow-empty -m init
done
home=$(mktemp -d)
BATON_HOME="$home" baton worktrees create "Cross repo" \
  --repo "$root/api" --repo "$root/web" --json
BATON_HOME="$home" baton worktrees --json
BATON_HOME="$home" baton worktrees --clean --json
```

The JSON create result carries `path`, `branch`, the `source`, `path`, and `baseRef` of every checkout, and a `skipped` array with `source` and `reason` for each repository Git could not read. The list marks `dirty`, `merged`, and `error` for the whole folder. The clean result removes every checkout and branch.

The formal gate is `local_docs/verification/task-folder-state-machine`:

```sh
JAVA_HOME=/opt/homebrew/opt/openjdk@21 \
PATH=/opt/homebrew/opt/openjdk@21/bin:$PATH \
TLA2TOOLS_JAR="$TMPDIR/baton-tla2tools.jar" \
bash local_docs/verification/task-folder-state-machine/run.sh
```

The real, rollback, and three mutant configs must finish with `all task folder checks passed`.

Worktree hidden tracked edits are proven by `worktree_cleanup_tui_probe.py --removal-guards` (parent `assume-unchanged` and `skip-worktree` edits) and `--submodule-hidden-tracked` (an `assume-unchanged` edit in `deps/sub`), plus the `local_docs/verification/worktree-hidden-edits-state-machine` gate with `IgnoreHiddenEdit`, `IgnoreIncompleteScan`, `ForceBlockedByScan`, and `RefuseClean` mutants.
Detached commit preservation is proven by `worktree_cleanup_tui_probe.py --detached-commit`, the `worktree::tests` cases `unforced_cleanup_keeps_detached_commits_on_a_new_branch`, `detached_cleanup_picks_a_free_branch_name`, `detached_cleanup_creates_no_branch_for_a_held_commit`, `forced_cleanup_keeps_detached_commits`, `a_commit_made_by_teardown_on_a_detached_head_is_preserved`, and `a_broken_ref_still_keeps_the_detached_commit`, plus the `local_docs/verification/worktree-detached-commit-state-machine` gate with `SkipPreserve`, `RemoveOnPreserveFailure`, `BranchForHeld`, `AllowDirty`, and `TreatUnreadableAsHeld` mutants.

## Gotchas
- A clean detached worktree can be cleaned without `--force`: cleanup re-reads HEAD right before removal, parks a detached commit that no durable ref holds on a new `detached-<folder>-<sha7>` branch (first free `-2`, `-3`, ... suffix, never moving an existing branch), creates no branch when a ref already holds the commit, still parks the commit when the reachability walk fails on a broken ref, re-reads after the trusted teardown so a hook commit is parked too, and keeps the checkout with `worktree cleanup refused: <reason>` when the branch cannot be created.
- A dirty source repository is refused, not snapshotted. Commit or stash first.
- The branch must be free in every repository; a pre-existing branch in any one refuses the whole plan.
- Checkout names use the repository basename, so `org-a/api` and `org-b/api` become `api` and `api-2`.
- Removal trusts the scanned folder and each checkout's actual Git source and branch, not the marker. A hand-edited marker that names an outside directory or another branch is refused before anything is removed.
- `/worktree --repo` skips the source repository's `baton.json` setup. Per-repository setup is a later slice.
