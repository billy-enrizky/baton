# Orchestration

## Sub-features
- Coordinator splits a goal into tasks, or answers a follow-up with a reply-only plan and no worker
- Per-task harness selection and optional reasoning effort (Codex, Claude, Cursor, Grok, and configured ACP agents)
- One git worktree per worker
- Trusted `baton.json` setup in every worker worktree before its implementor hook
- Parallel worker execution
- Durable run/task records
- `--list`, `--run`, and `baton runs wait` inspection, plus idempotent `--archive`
- `--plan-file` for deterministic plans
- Orchestrate mode as the default for new interactive sessions
- Worker commits, `--integrate`, and `worktrees --clean`
- Push worker branches and open PRs with `--open-prs` or `p` in the report
- Live per-worker progress in the TUI and with `--progress`
- An interleaved coordinator feed: each planner message keeps its full text and consecutive tool calls fold into one collapsed row, expanded by Ctrl+T or a click
- A settled transcript that keeps each coordinator message and one collapsed count per tool run after the live block disappears
- A worker tab that pins the header (version, folder, title, harness, permissions, billing) above the transcript and opens on the handoff prompt, showing only that worker's own activity
- A `/workers` deep dive that streams the selected worker's reply while it runs
- Tab and Shift+Tab switch between the orchestrator and worker threads when the composer is empty; a tab click uses the same switch path. The probe reads the PTY immediately and polls at 2 ms, and holds both click and key switches to 100 ms. `git_branch_label` reads the repository `HEAD` without starting a process, `BranchLabelCache` keeps the branch lookup off the store lock, and `TranscriptCache` retains up to eight inactive threads so returning to a worker reuses its rendered transcript
- JSONL progress with `--stream-json`, ending in the full report
- Worker questions, `needs_input`, and integration/PR decision gates
- Reviewer verdict per completed worker, with the `needs_review` run verdict
- One read-only orchestrator answer turn after a coordinator-planned run, stored as the run summary and shown first in the thread reply; plan-file, cancelled, and failed runs keep the planner summary
- The TUI passes the previous orchestration answer into the planner for a follow-up; a live follow-up probe proves the second planner summary names the file from the first run and both worker worktrees contain their files; the probe runs with and without `--review`, and the reviewer-enabled run settled both runs completed with review approved
- Worker follow-ups from `baton exec -t`, with `worker_followup` in the JSON result
- `/multi --worktrees` fan-out through a generated plan, one isolated worker per provider
- `/worktree` conversation fork bound to a one-task orchestration run
- `baton spawn` one-task shortcut without a coordinator or plan file
- A finished Codex worker archives its thread in Codex history after naming it from the task title (a chosen name stays), restores an archived rollout before a follow-up, fork, revert, compact, or `baton resume` opens it, and re-archives after a follow-up; a plain `baton exec` thread is never archived

## How to get to it (user POV)

New interactive sessions start in orchestrate mode: type the goal in the composer. If the source checkout is dirty, baton asks first: Enter snapshots the working tree into each worker, `s` runs a single harness in the live checkout, Esc cancels. The startup banner shows the version, cwd, mode, model, reasoning effort when set, permissions, and billing. `/effort high` sets the current thread effort and `/effort default` clears it. Exact greetings run one normal turn. A reply-only plan settles a completed run with no worker or worktree; a plan with no tasks and no reply falls back to one worker after a retry. `/orchestrate --plan-only <goal>` previews the resolved plan in an overlay without creating a run; Enter starts that exact plan, Esc returns the goal to the composer.
A bare `/orchestrate` opens a picker for orchestrate mode, single-harness mode, a plan-only goal, and recent runs. `/orchestrate off` or `/switch` moves to a single harness; `/orchestrate on` moves back. `/runs` lists recent runs, `/runs --all` includes archived runs, and `/runs <id>` reopens a stored worker report. MCP exposes the same durable history through `baton_orchestration_runs` and `baton_orchestration_report`.
`baton --mode single` starts a single-harness session; `baton --mode orchestrate`
forces orchestration. `baton --effort high` applies effort to an exec, new, or interactive thread; it is global only where the harness supports it. Set `"defaultMode": "single"` in `~/.baton/config.json` to opt out.

```sh
baton orchestrate --max-tasks 3 "Audit billing, add tests, update docs"
baton orchestrate --plan-only --max-tasks 3 "Audit billing, add tests, update docs"
baton orchestrate --list
baton orchestrate --list --all --json
baton orchestrate --run <run-id> --json
baton orchestrate --archive <run-id> --json
baton orchestrate --integrate <run-id> --json
baton orchestrate --integrate <run-id> --task 2 --json
baton orchestrate --open-prs <run-id> --json
baton orchestrate --open-prs <run-id> --task 2 --json
baton runs wait <run-id> --timeout-seconds 600 --json
baton orchestrate --progress --json "Audit billing, add tests, update docs"
baton exec -t <worker-thread-id> --json "use blue"
```

In the TUI:
```
/orchestrate --max-tasks 3 Audit billing, add tests, update docs
/multi --worktrees codex claude compare the API
```

`/multi --worktrees` does not call the coordinator. It writes a deterministic plan with one task per provider and starts the normal orchestration run, so the result is a durable report with worker worktrees, commits, `i` integration, and `p` PR shipping. Plain `/multi` keeps the live merged view and shared working tree.

`/worktree [title]` forks the current conversation into an isolated worktree and binds the new thread to a completed one-task run. The first successful turn commits through the worker follow-up path; the report then exposes integrate, ship, archive, and cleanup. Dirty source checkouts are refused, and the original thread stays in the source checkout.

While the coordinator works, the transcript shows what it is doing in order: its own messages, then the commands it ran. A message keeps its whole text. Consecutive commands collapse into one muted row such as `Ran 2 shell commands, ctrl+t expand`, so the live view stays about the work rather than a wall of commands. Ctrl+T, or a click on that row, expands every command with its full text and changes the hint to `ctrl+t collapse`; Ctrl+T or a click folds it again. Expanding is one gesture for diffs and coordinator detail, so a user learns it once.

When the run settles, the live block disappears, and the coordinator's own messages plus one `coordinator | Ran N shell commands` row for each tool run are stored in the thread, in arrival order. Phase notes stay live-only. A cancelled or failed run keeps the same trail, so a failed plan is not a blank screen.

The transcript shows a live per-worker list while the run is active: queued, running, completed with commit, failed with the error, or cancelled. Ctrl+C cancels the run, terminates the worker process groups, and kills a running repository setup command. If the orchestrator process dies, the next Baton start marks unfinished tasks failed, keeps completed tasks and commits, settles the run, and shows a recovery notice in the TUI. A run owned by another live Baton process is left alone. `--progress` prints the same lines to stderr. When it
finishes, the full-screen report lists each worker. A `?` row is waiting for input; the report prints its `BATON_QUESTION:` line, and Enter opens the worker thread so the answer can be sent as a normal follow-up. Up/Down selects a worker,
Enter opens that worker's thread (with its worktree as cwd), PageUp/PageDown
scrolls, and Esc closes the report. When the store is available, each worker reserves its thread before its harness process starts; otherwise the child reports it with `thread_started`. `/workers` can open the live harness thread immediately in the normal path. A thread opened from `/workers` while its worker is still running shows the reply text and the tool rows it runs as they arrive. A worker tab pins the compact header at the top, so the Baton version, working folder, title, harness and model, permissions, and billing stay visible while the transcript scrolls. The handoff prompt is the first transcript row, styled as the worker's input, and the run overview stays on the coordinator tab so a worker tab shows one job. When the worker finishes, Baton reads the stored transcript and replaces the live state. A completed run does not replace an open worker thread, and the `/workers` picker stays above the completed report. `/clear` also dismisses the report. Press `i` to
integrate completed worker branches: the report asks for confirmation, merges in
the background, then shows the merged, skipped, and conflicted workers. Press `p`
to push eligible worker branches and open one pull request per worker; the report
asks for confirmation, shows the PR URLs, and keeps them durable across restarts. Press `a` to archive the run; archiving is non-destructive, keeps durable history, and leaves worktrees for `baton worktrees --clean`.

## Driving it with the PTY/CLI harness
Use a fresh git repo and a plan file for a cheap deterministic proof. This runs one real Codex worker.

```sh
repo=$(mktemp -d)
home=$(mktemp -d)
git -C "$repo" init -q
git -C "$repo" config user.email test@test
git -C "$repo" config user.name test
echo base > "$repo/a.txt"
git -C "$repo" add .
git -C "$repo" commit -qm init
cat > "$repo/plan.json" <<'JSON'
{"summary":"one worker","tasks":[{"id":"pwd","title":"pwd check","provider":"codex","model":"optional-model-override","effort":"high","dependsOn":[],"prompt":"Run pwd and reply with the exact output. Do not modify files."}]}
JSON
BATON_HOME="$home" target/debug/baton -C "$repo" --yolo orchestrate --plan-file "$repo/plan.json" --json "verify worker cwd" > /tmp/orchestrate.json
jq -e '.status == "completed" and .tasks[0].text and .tasks[0].worktree.path' /tmp/orchestrate.json
BATON_HOME="$home" target/debug/baton orchestrate --list --json | jq -e '.runs | length == 1'
BATON_HOME="$home" target/debug/baton orchestrate --run "$(jq -r .run_id /tmp/orchestrate.json)" --json | jq -e '.tasks | length == 1'
BATON_HOME="$home" target/debug/baton ps --json | jq -e '.processes == []'
```

The worker text should contain the worktree path from `.tasks[0].worktree.path`, not the source repo path.

The zero-cost regression probe drives two scripted Codex workers. Each worker emits an `echo DEEP_TOOL` tool call, sends `WORKER_LIVE`, waits for the probe to open its thread and release it, then stores `WORKER_DONE`. The probe fails unless the tool row and live marker reach the open thread within 1,000 ms, the live marker arrives before the final text, and the stored `WORKER_DONE` transcript replaces the live text.

In live mode the probe writes `answer.txt` into the source repo and asks the worker to read it and reply with only its contents. The expected marker `42` is not in the prompt, so the echoed task cannot satisfy the final check. A real Codex run measured `Orchestrating` at 226 ms, the coordinator row at 299 ms, the worker row at 365 ms, all worker rows at 437 ms, the picker at 71 ms, the opened thread row at 121 ms, and the worker at 143 ms. The final reply was present. Evidence is `local_docs/verification/evidence/orchestrate-worker-probe-1796346104`.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/orchestrate_worker_probe.py \
  --binary target/debug/baton --fake-codex --max-dispatch-ms 1000 --max-deep-dive-ms 1000 \
  --max-tab-ms 100 --max-click-ms 100
```

The coordinator feed has its own zero-cost probe. It runs `/orchestrate say ok` against the scripted Codex, asserts the collapsed `Ran 1 shell command, ctrl+t expand` row hides the raw command, asserts the coordinator message appears after the tool summary, expands and collapses with Ctrl+T and with a click, then waits for the settled report, closes it with Esc, and asserts the stored `coordinator | WORKER_DONE` and `coordinator | Ran 1 shell command` rows with no live hint left:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/planner_feed_probe.py \
  --binary target/debug/baton --width 120 --height 40
```

The Codex worker archive probe drives the real TUI through a PTY with a scripted Codex app-server and CLI. It forces the first two archive attempts to fail so the retry schedule is visible without blocking the run report, checks the thread is named from the task title before the first archive, opens the worker tab and sends a TUI follow-up that restores the rollout before `thread/resume` and re-archives through the adapter, runs `baton exec -t` for the same restore and adapter re-archive without a CLI archive, runs `baton resume` and proves the CLI unarchives before the native open, and runs a plain `baton exec` thread that is never archived:

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/codex_worker_archive_probe.py \
  --binary target/debug/baton --width 120 --height 40
```

For the full multi-harness coordinator path, omit `--plan-file` and ask for explicit harnesses, for example:

```sh
BATON_HOME="$home" target/debug/baton -C "$repo" --yolo orchestrate --max-tasks 2 --json \
  "Use exactly two workers. One codex worker reports the package name from Cargo.toml. One claude worker reports the number of .rs files under src. Do not modify files."
```

## Gotchas
- Every worker thread stores the run goal on its thread row (`goal`, with `goal_paused` false). `precreate_worker_thread` sets it before the child starts, so a worker tab, a follow-up, and `exec -t` all carry the same objective as the dispatcher, and the `[goal: ...]` wrapper applies as it does on any thread. Proven by `a_worker_thread_is_precreated_in_its_worktree` and `orchestrate_worker_probe.py`, whose `worker_goals_ok` reads each worker row from the store.
- A worker that cannot finish says so with `BATON_QUESTION: <question>` as its last line. Baton marks it `needs_input`, keeps any commit, and refuses `--integrate` and `--open-prs` until the worker thread has a successful follow-up. `orchestrate --run <id> --json`, the TUI, and MCP all use the same report shape, which exposes the run verdict, goal, summary, and `tasks[].question`; the TUI shows the question and a `?` marker.
- Every worktree of a repository shares one `git stash`, so a worker that stashes can pop or drop another worker's entry. `WORKER_PREAMBLE` tells a worker to set work aside with a WIP commit instead, and to restore its own entry with `git stash apply <sha>` rather than a bare `git stash pop`, `drop`, or `clear`. Proven by `worker_prompt_names_the_shared_git_stash_hazard` and `orchestrate_worker_probe.py` `shared_stash_guidance_seen`, which reads the rendered worker transcript.
- Worker worktrees branch from `HEAD`, then receive a snapshot of tracked and untracked non-ignored source changes. The worker commit contains only paths the worker changed relative to that snapshot, so untouched dirty files stay out of the branch. The report sets `dirty_source` and exposes the snapshot base/tree per task. Integration rebuilds the worker result over the snapshot and uses it as a three-way merge against the source, so committing dirty source edits after the run does not produce a false same-file conflict.
- `--plan` is global plan permission mode. Use `--plan-file` for the orchestration plan. A task `model` overrides the provider config; omit it to use the configured default. A task `effort` is a lowercase reasoning level such as `low`, `medium`, `high`, `xhigh`, or `max`; omit it for the harness default. Codex and Claude take effort through their CLI, Cursor and Grok take the advertised ACP thinking level, a configured ACP agent takes the level it advertises, and Antigravity encodes the level in the model id. OpenCode sends the variant the worker model lists. The worker thread persists the effort, and the report exposes `tasks[].effort`.
- `dependsOn` accepts task ids or 1-based positions. A task starts only after every dependency completes; a failed or skipped dependency skips its dependents transitively. Duplicate ids, unknown ids, self-dependencies, and cycles are rejected before any worker starts.
- `--plan-only` resolves and prints the plan with effective models and efforts but creates no run, task rows, worktrees, or provider worker processes. Use it to review a coordinator plan or validate a plan file before spending worker turns. In the TUI, the same flag opens a preview overlay; Enter writes that exact plan and starts the normal runner, while Esc restores the goal to the composer.
- A run with one success and one failure is `partial`; all failures is `failed` and exits non-zero. A run with any `request_changes` or `failed` review verdict is `needs_review`.
- After each completed worker commits, the reviewer reads `git show --format= --patch <commit>` in the worker worktree (capped at 12,000 characters) plus up to 4,000 characters of the worker report, then answers `APPROVE` or `REQUEST_CHANGES`. A missing verdict fails closed as `request_changes`. The verdict is stored in `tasks[].review_status`, `tasks[].review_text`, and `tasks[].reviewed_at`; the report shows a `review:` line and the TUI marks a blocked worker with `!`. `--integrate` and `--open-prs` refuse a blocked task and name it. `"review": false` in `roles.json` skips the turn and records `skipped`. Old runs with no recorded review stay eligible.
- Worktrees are kept for review under `$BATON_HOME/worktrees/<run>/<task>`. Successful workers commit their changes as `baton worker: <title>`; the report and `--run --json` expose the SHA. `--integrate` merges completed branches into a clean source checkout, aborts on conflict, and skips already-merged workers. Use `baton worktrees` to list managed worktrees; JSON includes `shipped`, and the text state shows `clean | shipped` for a branch with a PR. `baton worktrees --clean` removes clean worktrees whose branch is merged or shipped; dirty worktrees, and unmerged branches without a recorded PR, require `--force`.
- `baton.json` `worktree.sharedDirectories` symlinks existing, gitignored directories such as `node_modules` or `target` into each worker worktree. Shared paths appear in the report; edits inside them affect the primary checkout.
- A trusted `baton.json` setup from the source identity root is selected once before workers start and runs in every worker worktree before the implementor hook and provider turn. This also applies to `/multi --worktrees` and `baton spawn`. An untrusted or changed config is skipped. Later config edits do not change the command list already selected for the run. A failed setup command stops only that worker, keeps its worktree, and writes one failed `project.setup` audit row with the source root as target and the worktree in the payload. Setup stdout and stderr are not shown in the run report; the report names the failing command number and exit code. Cancelling the run kills the running setup command, marks the worker cancelled, keeps its worktree, and audits the setup as cancelled.
- Watch a run started by the TUI or another client with `baton runs wait <run-id> [--timeout-seconds N] [--json]`. It opens the store read-only, polls until the run leaves `running`, prints the report, and exits 1 on a timeout; the JSON form keeps `timed_out: true` and the current status. Proven by `runs_wait_times_out_on_a_running_run` and `runs_wait_returns_when_another_writer_settles_the_run`.
- Answer a waiting worker from the CLI or an agent with `baton exec -t <worker-thread-id> "answer"`. It records the follow-up through the same path as the TUI, so the task leaves `needs_input` and the integration gate releases. `--json` returns a `worker_followup` object with the run, task, status, commit, question, and error.
- A finished Codex worker's thread is archived in its own Codex home after the turn settles: naming runs once from the task title, then `thread/archive` (or `codex archive`) retries after 0s, 2s, and 10s while a closing Codex process holds the writer lock, and the thread stays live if every attempt fails. A resume, fork, revert, or compact cancels a pending retry and waits out an attempt already running before restoring an archived rollout and opening the thread. A TUI or `baton exec -t` follow-up re-archives through the loaded adapter, `baton resume` unarchives before the native CLI opens, and a plain `baton exec` thread never archives. The archived rollout stays in `archived_sessions` where the session scanner already lists it. Proven by `codex_worker_archive_probe.py` and the `codex-worker-archive-state-machine` gate.
- Open a worker from the report and send a follow-up to continue its worktree. A successful follow-up commits the new changes, updates the task text and commit, refreshes the run verdict, and clears `merged_at` and `pr_url` when a new commit exists. A follow-up with no file changes keeps the previous commit and markers. A failed follow-up marks the task failed when it has no commit. If it already has a successful commit, the last result and its merge/PR markers stay intact; the thread shows the failure.
- A follow-up turn that creates a new commit marks the task's review `pending`, clears the old verdict, and leaves the merge and PR markers cleared. The task is not integrable or shippable until the reviewer reads the new commit. In the TUI, a completed follow-up with a new commit starts the reviewer automatically when `roles.json` has review enabled. `baton exec -t` does the same for a worker answer; pass `--no-review` to skip it. Press `r` in the report and confirm, or run `baton orchestrate --review <run-id> [--task N]`, to do it manually. `--review` uses the reviewer role and the same diff and evidence caps; it prints the updated run report and exits non-zero when any reviewer turn failed.
- `--open-prs` needs a git remote and `gh` on PATH. It uses `origin`, or the only remote when origin is absent, and bases each PR on the source checkout's current branch. Eligible tasks have a completed worker, a commit, a live branch, no merge marker, and no recorded PR. A retry skips recorded PRs and links an existing PR for the same head branch instead of creating a duplicate.
- `--archive` is idempotent and refuses a run whose durable status is still `running`. Archived runs remain readable by id; they are hidden only from the default list, and `--list --all` includes them.
- The coordinator retries once on invalid JSON. An empty or invalid plan, or an unusable coordinator response, retries once and then falls back to one direct worker instead of failing the run. A reply-only plan settles without a worker. Cancellation and a reply are the only pre-worker terminal outcomes.
- Orchestration runs record their owner PID and process start time. Startup recovery settles a run only when that owner identity is gone. Ownerless rows from older builds are left running because their liveness cannot be proven.
- A reply-only plan creates no worktree and completes with zero tasks; the planner reply is the run summary. A plan with both a reply and tasks is rejected, and a plan with neither retries once before the one-worker fallback.
- The multi-harness path costs real provider turns; use `--plan-file` for smoke tests. Exact greetings use a direct plan and do not call the coordinator; `/orchestrate hi` in the TUI routes to a single normal turn.
