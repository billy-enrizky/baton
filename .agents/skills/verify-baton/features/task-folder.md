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
- Cleanup keeps a checkout whose untracked files are hidden by `status.showUntrackedFiles=no` and whose same-size edit is hidden by `core.checkStat=minimal` with `core.trustctime=false`; the managed listing marks it dirty, `--clean` skips it with `dirty`, and an unforced removal that still encounters a hidden file refuses with `git worktree remove failed`.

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

## Gotchas
- A dirty source repository is refused, not snapshotted. Commit or stash first.
- The branch must be free in every repository; a pre-existing branch in any one refuses the whole plan.
- Checkout names use the repository basename, so `org-a/api` and `org-b/api` become `api` and `api-2`.
- Removal trusts the scanned folder and each checkout's actual Git source and branch, not the marker. A hand-edited marker that names an outside directory or another branch is refused before anything is removed.
- `/worktree --repo` skips the source repository's `baton.json` setup. Per-repository setup is a later slice.
