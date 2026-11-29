# Recent projects

## Sub-features
- `baton projects [--json] [--limit N]` lists distinct projects across the local store.
- Projects are grouped by `worktree::project_identity_root`, so every worktree of one repository shares one row and the main checkout's root is the path shown.
- Each thread stores its project root at creation in `threads.project_root`. A removed linked worktree keeps its repository project instead of becoming a phantom project at the deleted path. Threads written before schema version 12 backfill once from their working directory; a missing directory stays unknown.
- The store returns threads newest first, so the first thread of a project supplies its latest activity, its latest thread id, and the thread Enter opens.
- The default limit is 20 projects and the accepted range is 1 to 200. A project already in the list still counts threads after the cap, while a new project beyond the cap is omitted.
- `/projects` opens the same list as a picker. Up and Down select, Enter opens the latest thread in the selected project, and Esc closes.
- The picker header names the thread that Enter opens for the selected row.
- An empty store prints or shows that no project exists yet instead of opening an empty picker.
- JSON uses schema version 1 and carries `path`, `name`, `threads`, `last_active`, `latest_thread`, and `latest_title` for every project.

## How to get to it (user POV)
Open the TUI and type `/projects`.

From a shell:
```sh
baton projects
baton projects --json
baton projects --limit 5
```

## Driving it with the unit harness
```sh
cargo test --locked --lib projects::tests
cargo test --locked --lib thread_project_root_is_stored_and_backfilled
cargo test --locked --lib projects_lists_recent_projects_and_opens_the_latest_thread
cargo test --locked --test core projects_json_lists_recent_projects_and_limit
```

The module test creates a real repository and worktree, proves both threads land under the repository root, checks ordering, thread counts, the latest thread, and the limit, then removes the worktree and proves its thread keeps the repository project. The store test proves a live directory is stored at creation and a NULL root is backfilled by the version-12 migration. The empty-store test proves no invented project. The TUI test seeds three projects, checks the picker order and the `enter opens:` line, then selects the second project and requires its latest thread to open. The CLI test checks schema version 1, order, the limit, and plain output.

## PTY
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/slash_sweep.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence/projects-sweep
```

The sweep includes `/projects` and requires the picker header and the `enter opens:` line.

## Gotchas
- This is a read-only list. Registering a project that has no thread, setup scripts, and trusted project actions are not implemented.
- Archived threads still count as project activity, so a project with only archived threads remains listed.
- A thread whose working directory is not a git repository is its own project and uses the stored path unchanged.
- Project names can collide. The path disambiguates them.
