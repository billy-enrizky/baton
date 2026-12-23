# GitHub issue tasks

## Sub-features
- `/task` opens a picker of open issues from the `origin` repository and starts the selected issue as a task.
- The GitHub and Linear pickers use `Issues: N` or `Linear issues: N` accent titles, a repo or assignment line, two-space columns without pipe joins, and a responsive `↑↓ select, enter start, esc close` footer.
- `/task <number>` reads that issue directly and starts it.
- `baton task <number> [--json]` creates the same worktree from the CLI and runs a trusted `baton.json` setup in it.
- Starting a task creates a worktree under `~/.baton/worktrees/<id>/issue-<number>` on a `baton/<id>/issue-<number>` branch, switches to a new single-harness thread there, and prefills the composer with the issue title, URL, and a bounded body.
- A closed issue, a missing `origin`, an unauthenticated `gh`, or a non-number argument is refused with a notice and no worktree.
- A failed issue list or an empty list closes the dead-end picker and returns the error or `/task <issue-number>` path in the composer notice.

## How to get to it (user POV)
From a checkout with an `origin` on GitHub:

```
/task
/task 12
```

Or from a shell:

```sh
baton task 12 --json
```

The worktree is created at HEAD; the TUI thread stops before sending so the prompt can be edited. In text mode, the CLI runs a trusted source config in the new checkout and prints each command and exit. `--json` returns the setup result instead. Either mode exits nonzero after a failed command. An untrusted or changed config is skipped.

## Driving it with the unit and CLI harness
```sh
cargo test --locked --lib -- tasks:: task_ issue_picker
cargo test --locked --lib issue_picker_lists_the_number_title_and_labels
cargo test --locked --test core task_cli_
uv run --no-project python .agents/skills/verify-baton/scripts/linear_picker_probe.py --binary target/debug/baton
```

The tests prove that an open issue is read and bound to `origin`, a closed issue and a missing origin are refused, the prompt bounds a long body and marks the cut, the issue list parses labels, the worktree lands under `baton home` on an `issue-<n>` branch, `/task <n>` switches to a single-harness thread with a prefilled composer, the picker renders the title, repo, number, title, labels, and footer at 120 and 30 columns, Enter starts the selected issue, an error or empty list returns to the composer with the issue-number path, and a running turn or a non-number argument is refused. The Linear render test and the 18-check `linear_picker_probe.py` check the same title, assignment line, identifier, title, state, and footer on the GraphQL path; the latest probe passed 18/18 at `linear-picker-1798050548`. The CLI tests prove a trusted setup runs in the new checkout and records a `local_cli` audit row, an untrusted config is skipped without running, a failed setup command exits nonzero and records the failure, and a live host claim still leaves the created worktree visible with setup marked skipped.

The CLI was exercised with a fake `gh` and a real git fixture: `baton task 12 --json` created `/tmp/.../worktrees/<id>/issue-12` on `baton/<id>/issue-12`, and `baton task 12` printed the same path and the issue URL.

## Gotchas
- The forge is `gh`, bound to `origin` with `--repo <nameWithOwner>` just like the pull request flow, so a user-level default repository cannot redirect the issue read.
- Only open issues become tasks. A closed issue is refused instead of silently reopened.
- The issue body is capped at 1,200 characters in the composer and the cut is marked with the issue URL.
- The thread is not persisted until the first message is sent. A task the user abandons leaves its worktree behind; `baton worktrees` lists it and `baton worktrees --clean` removes clean, merged-or-shipped ones.
- `baton task` leaves the worktree in place when setup fails so the user can inspect it. The JSON result still carries the task path, branch, and setup exit codes.
- A live host claim prevents the CLI from reading or writing the store. `baton task` still reports the created worktree and returns `setup.status: skipped` with `reason: store_unavailable`; it does not run an unverified setup.
- The picker loads at most 30 open issues. A repository with more needs `/task <number>`.
- A load error or zero open issues closes the picker. Use `/task <number>` after fixing `gh` or the origin remote.
