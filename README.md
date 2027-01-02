<p align="center">
  <img src="docs-site/assets/favicon.png" alt="Baton logo" width="96" height="96">
</p>

# Baton

Baton is a terminal workspace for developers who use command-line coding agents and want one conversation that can switch between them, split work across them, and keep going when one hits a wall.

A harness is the coding agent CLI you already use, such as Codex, Claude Code, Cursor, Grok, OpenCode, or Antigravity. Baton drives the harness and keeps the thread, tools, and git history around it. It does not replace the harness or its subscription.

Site: https://baton.openbrowser.me
Docs: https://baton.openbrowser.me/docs

<p align="center">
  <img src="site/media/switch.gif" alt="Baton terminal demo: /switch lists every harness, then opens its profile and model list" width="820">
</p>

<p align="center"><em>Every harness, profile, and model in <code>/switch</code>.</em></p>

## What it can do

- Keep one conversation while switching harness or model.
- Split a goal into independent tasks and run each on the harness that fits.
- Give every worker its own git worktree and branch.
- Review each worker's commit before it can be merged.
- Rewind a turn, restore a checkpoint, retry failed work, and inspect usage.
- See live background commands and an `Input` marker when a harness waits for you.
- Quote an assistant reply with F7 and `q`; the provider reads the quote as reference material and your transcript shows it with any comment.
- Keep the machine awake while a turn runs, so a long turn is not suspended by idle sleep.
- Commit, push, open, review, and merge pull requests from the terminal.
- Read project files, search contents, and attach file mentions with `@`.
- Use Claude and Codex memory and skill files, sync MCP servers across harnesses, and run role hooks.
- Expose durable state as JSON and over MCP for other agents.
- Run on a harness login or an API key, with no Baton account.

## Table of contents

- 1\. [What Baton is](#1-what-baton-is)
  - 1.1 [The problem it solves](#11-the-problem-it-solves)
  - 1.2 [Who it is for](#12-who-it-is-for)
  - 1.3 [What a harness is](#13-what-a-harness-is)
  - 1.4 [What Baton is not](#14-what-baton-is-not)
- 2\. [What you can do](#2-what-you-can-do)
  - 2.1 [One conversation, many harnesses](#21-one-conversation-many-harnesses)
  - 2.2 [Parallel work with a reviewer gate](#22-parallel-work-with-a-reviewer-gate)
  - 2.3 [Recovery and review](#23-recovery-and-review)
  - 2.4 [A complete git loop](#24-a-complete-git-loop)
  - 2.5 [Agent-readable state](#25-agent-readable-state)
- 3\. [Install](#3-install)
  - 3.1 [One-line install](#31-one-line-install)
  - 3.2 [Homebrew](#32-homebrew)
  - 3.3 [From source](#33-from-source)
  - 3.4 [What else you need](#34-what-else-you-need)
  - 3.5 [First-run checklist](#35-first-run-checklist)
- 4\. [Start a session](#4-start-a-session)
  - 4.1 [Fresh session](#41-fresh-session)
  - 4.2 [Single-harness mode](#42-single-harness-mode)
  - 4.3 [Orchestrate mode](#43-orchestrate-mode)
  - 4.4 [Open an existing thread](#44-open-an-existing-thread)
  - 4.5 [Keep several threads open](#45-keep-several-threads-open)
  - 4.6 [Your first prompt](#46-your-first-prompt)
  - 4.7 [Help inside the app](#47-help-inside-the-app)
- 5\. [Core concepts](#5-core-concepts)
  - 5.1 [Harness](#51-harness)
  - 5.2 [Thread](#52-thread)
  - 5.3 [Turn](#53-turn)
  - 5.4 [Session mode](#54-session-mode)
  - 5.5 [Worktree](#55-worktree)
  - 5.6 [Run](#56-run)
  - 5.7 [Role](#57-role)
  - 5.8 [Checkpoint](#58-checkpoint)
  - 5.9 [Native session and handoff](#59-native-session-and-handoff)
- 6\. [The terminal interface](#6-the-terminal-interface)
  - 6.1 [Status bar](#61-status-bar)
  - 6.2 [Composer](#62-composer)
  - 6.3 [Pickers and previews](#63-pickers-and-previews)
  - 6.4 [Transcript](#64-transcript)
  - 6.5 [Keyboard](#65-keyboard)
    - 6.5.1 [Send and newline](#651-send-and-newline)
    - 6.5.2 [Interrupt and exit](#652-interrupt-and-exit)
    - 6.5.3 [Select and copy](#653-select-and-copy)
    - 6.5.4 [Steering and queueing](#654-steering-and-queueing)
    - 6.5.5 [Palette](#655-palette)
    - 6.5.6 [Thread tabs](#656-thread-tabs)
- 7\. [Slash commands](#7-slash-commands)
  - 7.1 [How commands behave](#71-how-commands-behave)
  - 7.2 [Session and model](#72-session-and-model)
  - 7.3 [Navigation and project](#73-navigation-and-project)
  - 7.4 [Review and recovery](#74-review-and-recovery)
  - 7.5 [Orchestration](#75-orchestration)
  - 7.6 [Git](#76-git)
  - 7.7 [Memory, skills, and settings](#77-memory-skills-and-settings)
- 8\. [Orchestration](#8-orchestration)
  - 8.1 [Plan](#81-plan)
  - 8.2 [Workers](#82-workers)
  - 8.3 [Reviewer](#83-reviewer)
  - 8.4 [Integrate](#84-integrate)
  - 8.5 [Ship](#85-ship)
  - 8.6 [Follow-ups](#86-follow-ups)
  - 8.7 [Roles and hooks](#87-roles-and-hooks)
  - 8.8 [Settle a stalled run](#88-settle-a-stalled-run)
  - 8.9 [Shared directories](#89-shared-directories)
  - 8.10 [CLI examples](#810-cli-examples)
  - 8.11 [Schedules](#811-schedules)
- 9\. [Git delivery loop](#9-git-delivery-loop)
  - 9.1 [Status, commit, push](#91-status-commit-push)
  - 9.2 [Checks](#92-checks)
  - 9.3 [Open a pull request](#93-open-a-pull-request)
  - 9.4 [Review a pull request](#94-review-a-pull-request)
  - 9.5 [Merge a pull request](#95-merge-a-pull-request)
  - 9.6 [Safety rules](#96-safety-rules)
- 10\. [Memory and skills](#10-memory-and-skills)
  - 10.1 [Memory files](#101-memory-files)
  - 10.2 [Skills](#102-skills)
  - 10.3 [Governed memories](#103-governed-memories)
- 11\. [MCP, host, and remote clients](#11-mcp-host-and-remote-clients)
  - 11.1 [Configure](#111-configure)
  - 11.2 [Tools](#112-tools)
  - 11.3 [JSON streams](#113-json-streams)
  - 11.4 [Start a host](#114-start-a-host)
  - 11.5 [Stdio protocol](#115-stdio-protocol)
  - 11.6 [Pair a client](#116-pair-a-client)
  - 11.7 [Manage grants](#117-manage-grants)
  - 11.8 [Audit log](#118-audit-log)
  - 11.9 [Attach from another terminal](#119-attach-from-another-terminal)
  - 11.10 [Take over a host](#1110-take-over-a-host)
- 12\. [Command-line reference](#12-command-line-reference)
  - 12.1 [Sessions and inspection](#121-sessions-and-inspection)
  - 12.2 [Turns and execution](#122-turns-and-execution)
  - 12.3 [Orchestration](#123-orchestration)
  - 12.4 [Data and maintenance](#124-data-and-maintenance)
  - 12.5 [Exit codes](#125-exit-codes)
- 13\. [Configuration and storage](#13-configuration-and-storage)
  - 13.1 [Files](#131-files)
  - 13.2 [BATON_HOME](#132-baton_home)
  - 13.3 [Permission modes](#133-permission-modes)
  - 13.4 [Roles](#134-roles)
  - 13.5 [Harness config](#135-harness-config)
  - 13.6 [Terminal capabilities](#136-terminal-capabilities)
- 14\. [Safety and recovery](#14-safety-and-recovery)
  - 14.1 [Approvals and permissions](#141-approvals-and-permissions)
  - 14.2 [Interrupted turns](#142-interrupted-turns)
  - 14.3 [Processes](#143-processes)
  - 14.4 [Worktrees](#144-worktrees)
  - 14.5 [Privacy](#145-privacy)
- 15\. [Troubleshooting](#15-troubleshooting)
  - 15.1 [doctor](#151-doctor)
  - 15.2 [Common problems](#152-common-problems)
  - 15.3 [Getting more detail](#153-getting-more-detail)
- 16\. [Development and verification](#16-development-and-verification)
  - 16.1 [Build and test](#161-build-and-test)
  - 16.2 [Verification](#162-verification)
  - 16.3 [User guides](#163-user-guides)
- 17\. [License](#17-license)

## 1. What Baton is

### 1.1 The problem it solves

Coding agents are useful alone and awkward together. Each CLI has its own session, its own model list, its own authentication, and its own idea of a working directory. When one agent gets stuck, you copy context to another. When several could work in parallel, you manage branches and terminals by hand.

Baton puts one terminal in front of all of them. The conversation, the repository, and the work history stay in one place while you change which harness is doing the work.

### 1.2 Who it is for

- Developers who already use a coding agent CLI and want a faster way to switch models or harnesses.
- People who want to run several agents on one goal without merging terminal tabs and branches by hand.
- Teams that want a reviewer pass and a normal git flow before agent work lands.
- Anyone who wants durable, inspectable state instead of a chat that disappears with the terminal.

### 1.3 What a harness is

In this documentation, a harness is a command-line coding agent. The supported harnesses are:

| Harness | What it is |
|---|---|
| Codex | OpenAI's coding agent CLI |
| Claude Code | Anthropic's coding agent CLI |
| Cursor | Cursor's terminal coding agent |
| Grok | xAI's Grok coding agent |
| OpenCode | The open-source coding agent |
| Antigravity | Google's Antigravity agent |

Baton starts the harness, sends the prompt, reads its structured events, and records the turn. The harness still uses its own subscription or API key. Cursor, Grok, and Antigravity speak ACP; Baton gives them read-only file access inside the thread working directory and does not advertise file writes. A picked reasoning effort reaches Cursor, Grok, and a configured ACP agent through the thinking-level option that agent advertises; a level it does not advertise is refused with the offered levels, and the turn continues on the current level. A model pick on an agent that advertises a model list goes through that option, and when the agent keeps its own model the TUI says so and records the kept model on the thread, so the declined pick is not replayed on the next turn. If an ACP turn reports idle before its prompt call returns, Baton keeps that session's workspace readable until the call settles. When ACP lists background terminals, the turn stays open and the TUI roster names each running command until the list clears; a terminal that reports an exit status drops from the roster immediately, and cancelling the turn still settles it right away. An Antigravity turn that ends with a missing plan model, an unknown placeholder model, a failed agent rebuild, or a corrupted thought signature fails and retires that isolated child, so the next turn starts a fresh session; a network notice or a transient provider status does not retire it. When `agy` retries a failed model call without an ACP update, Baton reads the `machine_generate.go` backoff line from the `--log-file` it passes to `agy` and shows a retry line with the attempt and next delay, classified as rate limited, server error, connection dropped, or temporary error. An OpenCode turn that produces no event for 120 seconds fails with a stopped-turn error instead of holding the spinner forever, and `BATON_OPENCODE_IDLE_SECS` changes that window. With `promptSuggestions` on, a completed turn offers its predicted next prompt in an empty composer, where Tab accepts it, Esc dismisses it, and typing replaces it: Claude waits a short bounded window for the CLI's frame, Codex samples the completed turn with a best-effort `thread/sample`, and ACP advertises `session.promptSuggestions` and follows `prompt_suggestions_update`, where an update with nothing offerable withdraws the suggestion. Delegated workers and compact turns never ask.

### 1.4 What Baton is not

- Not a hosted service. There is no Baton account, no telemetry, and no Baton model.
- Not a replacement for a harness. You install and authenticate the CLIs you want to use.
- Not a wrapper that hides the provider. Every turn is recorded, and failures are shown with the harness error.
- Not a force-push tool. Baton never force-pushes, rewrites your source history, or deletes work without an explicit command.

## 2. What you can do

### 2.1 One conversation, many harnesses

Use `/switch` to change harness, profile, model, and effort. The thread stays the same. The first turn on a new harness gets a bounded handoff built from the conversation and the working tree; after that, the harness resumes its own native session.

### 2.2 Parallel work with a reviewer gate

In orchestrate mode, one prompt becomes a plan. Independent tasks run in separate git worktrees and branches, each on the harness that fits. A reviewer reads every completed commit. Only an approved commit can be integrated or shipped.

### 2.3 Recovery and review

Every editing turn leaves a checkpoint. `/rewind` restores the conversation and optionally the code. A file restore refuses the repository's main checkout, where another thread can share the same files, and refuses any checkout with open work from another thread. The conversation rewind still completes, so you can continue without restoring files. `/retry` retries a failed or unverified turn on the same harness. `/review` shows the turn diff and sends line notes back as a steer or the next prompt.

### 2.4 A complete git loop

`/git` covers status, commit, push, pull request checks, opening a pull request, approving or requesting changes, and squash, merge-commit, or rebase merges. Every remote action has a preview and a recheck before it runs. Inside a task folder, `/git` first lists the checkouts with their branch and dirty state, and the chosen checkout gets the full git picker, so commit, push, and pull request actions run against that repository. Press `p` in that picker to preview and ship every checkout: each changed checkout is committed, every checkout on the task branch is pushed to `origin`, and a failed step stops the rest with a report that names what shipped and what did not. Press `P` to preview and open one pull request for every checkout that is pushed and has commits ahead of its base, with a per-repository report and a stop rule.

### 2.5 Agent-readable state

`baton status`, `threads`, `turns`, `queue`, `activity`, `agents`, `exec`, and `orchestrate` offer JSON output. An `exec --json` result carries the last plan the harness reported, when there is one. `exec --stream-json` and `orchestrate --stream-json` emit one event per line. `baton mcp` exposes the same store over MCP stdio, or over HTTP with a bearer token for remote agents.

## 3. Install

### 3.1 One-line install

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/billy-enrizky/baton/main/install.ps1 | iex
```

The installer downloads the release for your OS and checks its SHA-256. When the release archive is unavailable, it falls back to a source build when Cargo and git are installed.

### 3.2 Homebrew

```sh
brew install billy-enrizky/baton/baton
```

Upgrade an existing install with `brew upgrade billy-enrizky/baton/baton`. The formula is maintained in the `billy-enrizky/baton` tap, outside this repository.

### 3.3 From source

```sh
git clone https://github.com/billy-enrizky/baton
cd baton
cargo install --path . --locked
baton
```

### 3.4 What else you need

- At least one harness CLI on `PATH`.
- Git, for worktrees and the git commands.
- `gh`, for GitHub pull request checks, creation, review, merge, and `/task`; `glab`, for GitLab merge request checks, creation, review, and merge. A self-hosted GitLab whose host does not contain `gitlab` can set `BATON_FORGE=gitlab`.
- Optional: `rg` for faster file and content search. Without it, `/files` uses `git ls-files` and `/grep` uses `git grep` in a repository.
- Optional: `VISUAL` or `EDITOR` for opening files.
- Optional: Node or any other runtime your harness or MCP servers need.

See [Install Baton](install.md) for supported platforms, checksums, upgrades, and uninstall.

### 3.5 First-run checklist

1. Install Baton.
2. Install and log in to one harness, for example `codex login` or `baton login codex`.
3. Run `baton doctor` to confirm the harness is ready.
4. Run `baton` inside a git repository and send a prompt.

## 4. Start a session

### 4.1 Fresh session

```sh
baton
```

The workspace opens in the configured default session mode. Orchestrate is the default until you change the global default with `/settings` or `"defaultMode": "single"` in `config.json`. `/orchestrate off` changes only the current thread.

### 4.2 Single-harness mode

```sh
baton --mode single
```

One harness handles every turn. Use `/switch` to change the harness, profile, model, and effort, or `/model` to change only the model.

### 4.3 Orchestrate mode

Orchestrate is the default. A composer prompt becomes a goal, a planner splits it, and workers run in separate worktrees. Each worker checkout runs a trusted `baton.json` setup before its implementor hook and provider turn, so dependencies are ready even when `/multi --worktrees` fans out across harnesses. Ctrl+C stops a running setup command and marks that worker cancelled. Use a bare `/orchestrate` to switch modes or open a plan-only goal.

### 4.4 Open an existing thread

```sh
baton -t <thread-id>
baton threads
```

`baton threads` lists each thread's short id, title, harness, effective profile, model, mode, phase, turn count, and queue count. `--json` also includes the goal. `baton -t` opens one and keeps its saved session mode.

`baton project clone <url> [--path <dir>]` runs `git clone` without a shell, refuses an existing destination, derives the directory from the last URL segment when `--path` is omitted, and registers the new repository. `baton project add <path>` registers a project directory. A path inside a git worktree registers the main repository root, and adding the same project again only moves its last-opened time. `baton project remove <path>` removes only the registration; threads and their project identity stay. A repository can list setup commands in `baton.json` under `worktree.setup`. `baton project trust <path>` records the exact config bytes. A trusted setup runs automatically after `/task`, `/worktree`, or `baton task` creates a new checkout, and in every worker worktree created by orchestration, `/multi --worktrees`, or `baton spawn`; an untrusted or changed config is skipped. The same file can list teardown commands under `worktree.teardown`, and per-turn commands under `turn.before` and `turn.after`. The trust prompt lists every section with when each runs, and the digest covers them all. A trusted `turn.before` runs in the thread checkout before each provider turn and a failure refuses the turn; a trusted `turn.after` runs after a completed turn and a failure is reported without changing the result. An untrusted turn hook is named and skipped. A timed-out hook stops its whole process tree: Unix kills the process group, and Windows terminates the job object that holds the hook and its descendants. `baton worktrees --clean` runs the trusted teardown in the worktree just before removal; a failed teardown keeps the worktree and names the reason. A checkout with a paused merge, rebase, cherry-pick, revert, autostash, bisect, or sequencer operation, a locked Git index, a paused operation in an initialized submodule, or a missing project folder is kept with the reason even under `--force`, because removing it would discard the saved state. A locked index asks you to wait for the other Git process, or to remove the lock only after confirming it is stale. A forced cleanup whose status check fails, for example on a corrupt index, still checks for paused operations before removing the directory. Cleanup checks the paused-operation guard again after the trusted teardown, so a hook cannot open the gap it just closed. A task folder preflights every checkout before removing the first one, keeps the whole folder when a later checkout refuses, and reports any checkout removed before a later failure. A missing source folder only guards a checkout that still exists, so an interrupted creation can still finish removing its marker and any remaining checkouts. Any edit to `baton.json` requires trusting it again. `baton project setup <path>` remains the explicit path, prints each command, and asks for confirmation unless `--yes` is set. A setup that fails or is cancelled leaves a pending marker in the store, and the next turn started in that checkout retries the trusted setup before the provider runs; only a completed setup clears the marker, so a repeated failure keeps failing the turn with the reason. `baton projects [--json] [--limit N]` lists registered projects and projects derived from threads, newest first, including a registered project that has no thread yet. A project root whose folder is gone or not a directory is marked `missing` in the text output, `--json`, and the `/projects` picker. When a thread's workspace folder is missing, a TUI send pauses: the prompt stays in the composer, the notice and composer hint name the path with `/move <path>`, and the queue drain, review notes, retries, auto-continue, orchestration, and other send paths stay blocked until the folder is restored or `/move` rekeys the thread. Restoring the folder flips the hint to ready-to-send and Enter sends the kept prompt. `/projects` opens the same list in the TUI; Enter opens a project's latest thread, or starts a new thread in that project when it has none, `a` inserts `/projects add ` for an existing checkout, `c` inserts `/projects clone `, `/projects clone <url> [path]` clones in the background and opens the new project in the picker when it finishes, and `r` removes a registration after confirmation while leaving threads and files in place. `/projects add <path>` registers a directory, using the main repository root when the path is a worktree.

### 4.5 Keep several threads open

Each thread you open stays in a tab strip above the transcript. The active tab is highlighted and shows its position, starting at `1:`. Click a tab or press Alt plus its number to jump to it, so you can move between an implementation thread, a review thread, and a side chat without going back to the picker. A tab you return to reuses its rendered transcript instead of rebuilding it, restores the scroll position you left, and returns its composer draft with the caret where you left it.

The strip appears once a second tab is open. It shows up to nine labels at a time and slides to keep the active tab visible, with a `...` marker for hidden tabs on either side. Tab and Shift+Tab reach every open tab, including positions past nine; Alt+1 through Alt+9 jump to the first nine. Alt+Left or Alt+H goes back and Alt+Right or Alt+L goes forward through the threads you visited this session, up to 100 visits: a new visit after going back clears the forward entries, a closed tab is forgotten, a thread that was archived is skipped, and pickers stay out of the history. A running turn keeps running when you switch away; its tab carries a `*` marker and keeps streaming, and the next visit shows everything it produced. A live background command carries `bg`, and a background wait that needs you carries `?`. A running orchestration worker that has sent no activity for a minute carries `~`. A queued follow-up starts automatically when its background turn finishes, unless the thread's harness changed and a handoff preview needs your review; that one stays queued for the next visit. Archiving a thread closes its tab. A tab switch is refused while a request waits for your answer or a picker or full-screen view is open, so the current surface is never torn in the middle. Starting a thread that has not been sent yet keeps it in its tab; send one message to save it.

`/pane` shows another open tab beside the active one, with its own transcript, running marker, and live tool or stream tail. Alt+W swaps focus between the panes, so the composer follows the thread you are reading. Alt+[ and Alt+] resize the split, dragging the divider with the mouse does the same, and `/pane wider`, `/pane narrower`, and `/pane reset` cover the command line. `/pane close` hides the second pane. If a split terminal is also open, it sits below the secondary thread and the secondary column divides in two rows; `/pane term-wider`, `/pane term-narrower`, and `/pane term-reset` size those rows, and ctrl+b hands the keys between the terminal and the composer without closing it. Each thread remembers its own secondary pane and split, so a tab switch restores that worktree's layout; a new thread starts with no pane. A narrow terminal stacks the panes instead of placing them side by side.

### 4.6 Your first prompt

Type what you want in plain language. Examples:

- "Add a retry to the upload client and test it."
- "Audit the billing settings, add the missing tests, and update the docs."
- "Explain how the cache invalidation works."

In orchestrate mode the planner runs first and the run report shows the task split as workers start. Use `/orchestrate --plan-only <goal>` to review a plan before anything runs; Enter starts it, and Esc returns the goal to the composer.

### 4.7 Help inside the app

- `/help` shows the common paths.
- `/help all` opens a scrollable list of every command and its description; type a command and a space for its syntax.
- `baton doctor` checks what is installed and what to do next.
- `/status` shows the current thread, effective permissions with the selected mode and provider default, host memory, disk, and load, phase, goal, queue, adapter state, the cached rate-limit plan with window percentages, and any banked reset-credit count. The status bar adds a compact memory or disk badge after its first sample when either is short (`!` elevated, `!!` severe), and a ten percent dead band keeps a value hovering at a threshold from making the badge flicker between samples.

## 5. Core concepts

### 5.1 Harness

The coding agent CLI that performs a turn. Baton can switch harnesses inside one thread.

### 5.2 Thread

A durable conversation with an id, a working directory, a harness, a model, a session mode, and a transcript. Threads survive restarts. A side chat is a fork marked as belonging to its source thread; `/btw` opens one and leaves the source unchanged. An archived thread stays out of the default lists and `/inbox` until `/unarchive`, and a running turn blocks the archive.

### 5.3 Turn

One prompt and the agent's response, including tool calls, a diff, usage, and a phase such as running, completed, failed, or unverified.

### 5.4 Session mode

`single` sends each prompt to one harness. `orchestrate` sends a goal to a planner first. The mode belongs to the thread.

### 5.5 Worktree

A separate checkout of the repository on its own branch. Orchestration workers each get one, so parallel edits do not collide.

### 5.6 Run

One orchestration attempt. A run has a plan, workers, commits, review verdicts, and a final status such as completed, partial, failed, cancelled, needs_input, or needs_review.

### 5.7 Role

A named provider, model, effort, and markdown prompt. Hooks are declared globally in the same roles file. Baton has four roles: orchestrator, planner, implementor, and reviewer.

On a thread with no turns, `/role <name>` pins that role to the thread. The thread switches to single mode and to the role's harness, model, and effort, and sends the role prompt before every turn. If the role config cannot load, the pinned thread's turns fail instead of running without the role. `/role off` clears the pin. The pin does not start an orchestration run.

### 5.8 Checkpoint

A hidden git ref that captures the working tree at a turn boundary. It powers `/rewind`, `/review`, and `/diff`. A turn that changes nothing does not write one.

### 5.9 Native session and handoff

Each harness keeps its own native session per Baton thread. Later turns send only the new message, which keeps provider prompt caches warm. The first turn on a harness with no session gets a handoff built from prior messages and the working tree, with a 24,000-character budget. The handoff reads only the newest unseen messages needed for that budget, always keeps the newest real user instruction, and marks earlier messages as omitted, so switching on a long thread stays fast. A harness switch, or a profile switch on the same harness, shows that handoff in a preview first. When the same harness and profile lost the session, for example after a move or sign-out, the turn sends at once and Baton builds the same handoff without a preview.

## 6. The terminal interface

### 6.1 Status bar

The top of the screen shows the Baton version, working directory, session mode, current harness and model, reasoning effort when set, permission mode, and billing source. A queue, goal, or stale-turn warning appears when relevant. A goal adds a clock beside the mode (`goal 12m`), which freezes while the goal is paused (`goal paused 3m`) and continues from the same value on resume; the clock is stored with the thread, so a tab switch, a restart, or another harness in the same project shows the same elapsed time. A live background command adds `1 background` or `2 background` beside the mode, and a wait that needs you adds `Input`.

An idle session does not repaint on a timer. Baton draws on input and background events, keeps 32 ms frames while a spinner or loading picker is active, and checks idle background work four times a second. An open terminal pane wakes the loop only when its child writes, so a quiet shell costs no frames and no 32 ms polling. This keeps an empty terminal near zero CPU and avoids unnecessary terminal and GPU work.

`/term` opens a terminal in the thread directory by default. On macOS, a bare `/term` starts zsh as a login shell, so `~/.zprofile` is read; other shells and platforms keep the inherited environment. A repository can put a default command in its own `baton.json`: `terminal.shell`, `terminal.args`, `terminal.cwd`, and `terminal.env`; relative cwd values resolve against the repository root. The first bare `/term` shows the command, directory, and environment names and asks for terminal trust; `y` records a separate terminal trust row and audit event, and later runs open directly until `baton.json` changes. Setup trust is separate, so approving the terminal never approves `worktree.setup`. `/term <command...>` always runs that command and does not read the project section. Environment values are never printed. When a pane closes or Baton quits normally, the newest 200 lines and at most 16 KiB of its plaintext output are saved in `terminal-panes.json` with owner-only permissions on Unix; the next launch seeds them above the new pane. Anything printed in the pane, including a secret echoed by a command, is part of that snapshot. The environment is not saved: a reopen re-resolves the configured shell, configured agent, or project environment from the current config, and a project value is applied only while its current config digest still matches the terminal trust row.

### 6.2 Composer

Pressing Enter shows the sent row and `Thinking` immediately, before the harness process starts. The pending state survives a tab switch and clears when the turn starts, queues, finishes, or is rejected. When a background task needs you, the composer says so and `/status` names the task. The composer is where prompts, slash commands, and file mentions are typed. The input is a separate bordered box above the provider, model, and mode line. A click inside the box expands it to a six-row rectangle, a wrapped draft grows the expanded box to eight rows, and the first draft row and the meta line stay on the same screen rows. Escape collapses the expanded box when no completion list is open and no turn is running, and a click outside the box collapses it too. A bare `@` opens the ranked project file list immediately, and `@` followed by part of a project path narrows it to matching directories with a trailing slash, then ranked files. One or more leading `./`, `../`, `/`, or `@` prefixes do not change the match, so `@./src/ma`, `@../src/ma`, and `@@src/ma` find `src/main.rs` and `@./My File` finds a spaced file name, while dotfiles such as `.env` keep their dot, a bare `.` or `..` clears the query, an accented directory like `My Café Dir/` still matches `@My Café`, and a space right after the prefix stays prose. An absolute path, or a `~/` path, that names an existing file is offered as an `absolute file` and inserted unchanged, so a prompt can reference a file outside the project. Tab or Enter replaces only the mention. The same picker matches composer model mentions by harness and model id words past a space: `@openrouter kimi` finds a configured `openrouter/moonshotai/kimi-k3` under `opencode`, and accepting writes the bare `model:<provider>/<model> ` form. An active mention stays anchored across a space so the picker does not close between words, `meet @ 5pm` never opens it, and past a space only a path that literally holds the typed words stays offered. CJK text and full-width punctuation end a word, so `看看@ma` starts a search, while addresses such as `a@b` stay literal. Starting the composer with `!` switches it to Terminal mode: the welcome banner and logo give way to one centered Terminal mode card that names the thread, harness, and model. The composer border carries the same title, and the status bar names `terminal` while you compose or run a command. No second thread is created, and the command runs in the thread that is already open. File and slash completions stay off so shell syntax stays literal, and Esc returns to chat. Enter runs one command in the current thread and working directory. Its block starts with `• Terminal | <mode> thread`, shows the command after a `$` prompt, keeps output behind a `│` gutter, and ends with a green `✓` or red `✗` exit status. Tool rows name the action in bold, dim the detail, hide a shell launcher wrapper and a command's leading setup lines (comments, `set` lines, plain assignments, `cd` chains, and backslash continuations), and wrap a long command under a two-column hanging indent; an expanded row keeps the full command. The command and result are adjacent persisted rows in that same thread transcript, so they survive a tab switch and a restart. The command is not sent to the harness or added to the model context, no second thread is created, and it is not an interactive terminal: one command runs at a time with a 60-second limit.

Vim composer mode is opt-in: set `"vimMode": true` in `config.json` or choose `vim composer mode` in `/settings` (off by default). While it is on, the composer block title shows ` NORMAL ` or ` INSERT `. A plain Escape in insert mode enters normal mode and steps the caret one character left inside the line; `i` and `a` return to insert. Normal mode takes counts from 1 to 9 capped at 9999, `h`, `l`, `0`, `$`, `w`, `b`, `x` (delete up to the line end), `~` (toggle case, never across a newline), and `u` (one-step undo), while Enter, Tab, pickers, and Ctrl chords keep their composer actions and unknown plain keys are swallowed. A send returns the empty composer to insert mode. `/keymap` adds `toggle_vim_mode` as the eighth rebindable global action (unbound by default) to flip the mode live.

### 6.3 Pickers and previews

An approval request shows the provider's own choices. Up and Down select a row, Enter sends it, and y, a, and n keep the standard allow once, allow for session, and deny shortcuts. A request from a child thread names that thread in the header. When an ACP request carries only a tool call id, the card names the tool and shows its command or path from the call the agent announced earlier, so it never reads as a bare permission prompt.

Some providers also ask a question before continuing. The same overlay lists the choices, walks multiple questions in order, and allows a custom answer when the provider permits one. An Antigravity elicitation form becomes the same overlay, a plain string field becomes a single-line free-text question, and the chosen option title is sent back as its value. A long question pages five rows at a time with Alt+PageUp and Alt+PageDown, the footer names the current page, and a hard line break in the question keeps its own row. Inside a multiline custom answer, Shift+Enter or Alt+Enter adds a newline and keeps the wrapped text under its `answer:` row. A single-line answer folds typed or pasted line breaks to spaces, submits on Shift+Enter or Alt+Enter, and omits the newline hint from its footer. On a terminal that reports key-repeat events, a held Enter does not answer the current or next question; a terminal that sends only presses still answers each question. A secret answer is masked on screen. If a turn finishes with the question still unanswered, the card stays and the answer starts a follow-up turn: Codex receives its tagged question-reply envelope, and other harnesses receive the readable question and answer.

Most commands open a picker instead of requiring memorized syntax. Pickers show their keys, the current selection, and the relevant detail. The `/model` suggestion row names the current harness and model, so the user sees what the picker will change before opening it. Remote actions open a preview first and recheck the live state before they run. When the terminal bell is enabled in settings, Baton rings once when a turn finishes, an approval arrives, or a provider asks a question. A two-second limiter mutes repeats.

`/preview` opens a full-screen read-only snapshot of a project file with a numbered gutter, a target-line marker, and a range header. Arrow, PageUp, PageDown, Home, and End scroll; `o` opens the file in your editor, `r` reloads at the current line, `f` reveals the file in Finder, Explorer, or your Linux file manager and confirms it in the header, and Esc closes. Bare `/preview` opens the file picker, and Ctrl+P in `/files` previews the selected row. On a terminal at least 80 columns wide, the file picker shows a live preview of the selected file beside the list, and Up or Down updates it. The snapshot is capped at 2 MiB and 5,000 lines; a path outside the project root, binary content, or a missing file is refused. Code files are syntax-highlighted by extension for Rust, JavaScript, TypeScript, Python, shell, JSON, TOML, YAML, and diff. It does not add a message, change the thread, or open a second thread.

`/plan` opens a scrollable overlay of the last plan the current harness reported, with `✓`, `▸`, and `○` markers. A markdown plan renders its markdown, and a file plan shows its URI. Long steps, markdown, and explanations wrap instead of being cut off, and the header names the turn that reported the plan when the harness supplies one. The overlay never edits the plan. The last plan for each thread and harness is saved with the thread, so `/plan` still works after a restart; new work, `/multi`, orchestration, and a rewind clear it. An orchestration worker's plan is stored on that worker's thread once the worker settles. In plan mode (`/mode plan`) Enter accepts the plan, switches the thread to the default permission mode, and sends nothing. Esc closes the view and pre-fills an empty composer with `revise the plan: `. `r` rejects the plan and pre-fills `reject this plan and propose a different approach: ` while leaving the thread in plan mode. Outside plan mode Enter and `r` say the view is read-only. Up and Down, PageUp and PageDown, Home, and End scroll; `q` always closes.

### 6.4 Transcript

The transcript streams Markdown with reflowed prose, level-aware headings, checklists, labels for nested lists, syntax-highlighted code, tables, aligned columns, tinted diffs whose code keeps its syntax colors, and one row per tool call. When the composer is empty, Home jumps to the oldest line and End returns to live output; Ctrl+Home and Ctrl+End do the same while a draft is present. The scroll indicator names both ends. A thread longer than 200 messages opens on its newest page, so a very long transcript paints quickly and stays small; the header says older messages are available, and Up at the top loads the previous page in place. `/find`, `/links`, `/changes`, and `/context` still read every stored message. Table cells keep inline bold, code, italics, and links, and a wide character keeps its real display width. A table too narrow for its columns becomes one labeled record per row, so every field stays readable without raw pipes. Soft line breaks inside a paragraph are joined and wrapped to the terminal width. Wrapping happens between words: a list or quote continuation stays under its text, display width decides the row budget, and a word wider than the row breaks only when it cannot fit on its own row. Headings render without raw `#` markers and step through accent underlined, lavender bold, white bold italic, and muted italic by level. Inline italic, bold, strikethrough, code, and links keep their meaning, and a bare URL or an angle-bracket autolink is underlined like a link while sentence punctuation stays plain. Task lists use `☑` and `☐`; nested bullets step through `•`, `◦`, and `▪` with accent, lavender, and muted markers, and nested ordered numbers switch color by depth while both `1.` and `1)` delimiters are accepted. A fenced code block names its language in a tinted header, fills every row with the same band, and highlights keywords, strings, numbers, comments, functions, and diff lines for Rust, JavaScript, TypeScript, Python, shell, JSON, TOML, YAML, and diff blocks. Typing past the composer width flows onto the next visual row, wide glyphs count as two columns, and the caret and mouse clicks follow the wrapped text. User prompts use a `›` gutter, an assistant response starts with a muted provider and model row with the body inset two columns, and the composer tints a leading slash command in amber, `@file` and `$skill` tokens in lavender, bare links in underlined lavender, and backticked code on a tinted pill so each typed part reads distinctly before Enter. A link whose label equals its destination is shown once. A link label can contain nested brackets, a destination can contain nested parentheses, and a zero-width non-joiner stays in the label; sentence punctuation after the closing parenthesis stays plain. Running tools show a status; completed and failed tools keep their result. A diff longer than twelve rows collapses to a preview with `… N more lines. ctrl+t expands.`, and a multi-file change keeps every file's path and counts in that preview; Ctrl+T expands every long diff inline and changes the hint to `ctrl+t collapse`. Long diff rows wrap at the terminal width. Titles, tab labels, and picker rows truncate on grapheme boundaries, so a family emoji, a flag, or a combining mark is never split, and the ellipsis stays within the width budget. The orchestration report wraps a long goal, summary, worker text, error, or review instead of clipping it, and an approval wraps its command or path across up to six rows. Live coordinator, worker, and activity rows also wrap, and the header and composer wrap a long provider, model, or billing line instead of running past the edge. Right-to-left prose, headings, quotes, and list bodies are reordered for terminals that leave ordering to the application (Windows Terminal, Ghostty, and Alacritty), with list markers and hanging indents kept on the left; inline code and URLs stay left-to-right, code blocks keep their own order, table columns keep their order while right-to-left cells reorder, and copy and mouse selection keep the original logical text. Each wrapped row keeps the paragraph direction, balanced-parenthesis URLs stay intact, and `BATON_BIDI=0` or `BATON_BIDI=1` forces the pass off or on. A quoted assistant reply in a user prompt renders as an `❝ Assistant quote` block with a colored quote bar, an italic quote, and an accent `↳ Comment:` line when you added a comment; the raw `t3-citation://v1/` link stays in storage, `/export` emits the readable block instead of the link, and the provider receives `[assistant-quote-N]` plus one `<assistant_citations>` JSON block.

### 6.5 Keyboard

#### 6.5.1 Send and newline

Enter sends. Shift+Enter or Alt+Enter adds a newline. Pasting a multi-line prompt keeps it in the composer. The `/settings` send shortcut row, or `"sendShortcut"` in `config.json`, picks `enter` (default), `ctrl-enter`, `shift-enter`, or `ctrl-enter-multiline`: under `ctrl-enter` and `shift-enter` a plain Enter adds a newline and the chord sends, under `ctrl-enter-multiline` a plain Enter sends a one-line draft and adds a newline once the draft contains a line break, Ctrl+Enter sends in every mode, Alt+Enter and Ctrl+Shift+Enter always add a newline, and a plain Enter with the completion list open accepts the highlighted row instead of sending. Composer hints name the active send and newline chords.

#### 6.5.2 Interrupt and exit

Ctrl+C interrupts a running turn or cancels an orchestration, including its worker process groups and any running repository setup command. Press it twice when idle to exit. Esc closes a picker or preview. In the composer, Esc interrupts a running turn first; otherwise it collapses the expanded box, clears the draft (closing an open completion list), or arms the double-Esc rewind picker.

#### 6.5.3 Select and copy

Drag in the transcript to select text across wrapped rows. Press F7 for keyboard selection: Up and Down move one line, PageUp and PageDown move ten, Home and End jump to the oldest and newest line, `y` copies the cursor line, `v` anchors a range, `Y` copies through the cursor, `o` opens the first http or https URL on the cursor line, `q` quotes the selected lines inside one assistant reply, and Esc closes. A selection that crosses replies or starts on a user message is refused. `q` inserts an Assistant quote link on `t3-citation://v1/` into the composer and opens an optional comment editor: Enter saves (an empty comment is dropped), Esc keeps the plain quote, and the notice says whether a comment was kept. On submit the provider receives `[assistant-quote-N]` with one trailing `<assistant_citations>` JSON block instead of the link, quoted text is reference material that never dispatches a skill, and a `$skill` in your comment or prose still dispatches. The transcript and `/export` show the quote and comment as a colored blockquote while the stored message keeps the link. `/copy` opens a list of assistant replies; choose one, or run `/copy 1` for the latest. Copy keys are shown in each overlay; the activity, review, and tool-call views use `y`.

#### 6.5.4 Steering and queueing

While a turn is running, a new composer message is sent as a steer on Codex, Claude, and OpenCode 2 or newer. Other harnesses queue it durably. A steer rejected after you stop the turn is queued instead of starting a turn you did not ask for, so Stop always stops. A bare `/queue` opens the queue: Enter sends, `e` edits, `d` deletes, `c` twice clears, and Ctrl+Up/Ctrl+Down reorders. On Claude, after the steer is written, a running foreground Bash, PowerShell, or Task call is asked to move to the background so Claude can read the steer without waiting for the tool to finish. A foreground call that a later call in the same batch waits on stays in the foreground, because Claude starts that later call as soon as the first one moves.

#### 6.5.5 Palette

Ctrl+K opens the command palette. It filters built-in actions, threads, and recent files as you type. Enter runs an action, opens a thread, or inserts a file path; Esc closes it. Ctrl+K is ignored while a picker is open, so it cannot replace work in progress.

#### 6.5.6 Thread tabs

When the composer is empty, Tab moves to the next open thread and Shift+Tab moves to the previous one, so an orchestrator and each running worker switch with one key. With the orchestration report open, Tab or Shift+Tab closes the report and opens the next or previous thread, so the report never traps the one-key cycle. Every worker thread also stores the run goal, so a deep dive, a follow-up, and the worker tab all show the same objective the coordinator planned against. Worker tabs keep plan order even when a later worker's worktree finishes first, so the cycle walks worker 1, worker 2, and worker 3 in the order the plan lists them. The strip slides to keep the active tab visible and marks hidden labels with `...`, so a cycle past nine tabs keeps its place on screen. A tab click takes the same switch path, so the mouse and the keyboard feel the same. A worker that published its thread id before its stored row was readable joins the cycle on the next Tab press, and a worker tab you closed on purpose stays closed. Click a worker row in the orchestration panel to open that worker with the same path. Alt+1 through Alt+9 jump directly to the tab in that position, and Alt+0 does nothing. Returning to a tab also restores the scroll position you left and the caret in its composer draft, so a long worker transcript does not jump back to the bottom and a mid-draft edit resumes where it stopped. The strip only appears when more than one thread is open, and every open thread keeps its own transcript, composer draft and caret, prompt history, goal, permission mode, and live turn state. A tab in another working directory also reloads that directory's custom commands. Closing a worker tab returns to the coordinator that opened it; closing an ordinary tab switches to its positional neighbor. Closing a tab drops it from every saved pane pair, so the remaining tab restores its own pane instead of a blank split. A tab whose turn is still running shows a `*` after its title until that turn settles.

`/pane` opens a picker for the second pane. Alt+W swaps the active and secondary threads, Alt+[ and Alt+] resize the split, a mouse drag on the divider resizes it too, and `/pane close` closes the second pane. The second pane is read-only; its header names the tab, and its body shows the transcript tail plus any live tool or stream rows for that thread. With a split terminal open, the secondary column holds the thread above the terminal, `/pane term-wider`, `/pane term-narrower`, and `/pane term-reset` move the divider, and ctrl+b toggles terminal focus.

`/diff` shows the turn's recorded diff, which covers only that turn's own edits; an older turn with no recorded diff falls back to a checkpoint-to-worktree diff. On a wide terminal it opens in the secondary pane so the conversation stays visible. PageUp and PageDown scroll the diff, and Alt+D closes it. `/clear` closes it too. A narrow terminal keeps the full-screen diff fallback.

## 7. Slash commands

### 7.1 How commands behave

Type `/` to see commands. Typing a command followed by a space always answers: it lists valid choices, shows the argument syntax, or says the command takes no arguments. Partial text filters the choices; Tab completes; Enter runs a complete command. If you move through the choices with Up or Down, Enter completes the highlighted one instead. The direct forms remain available for scripts. Ctrl+K opens the same actions as a palette, with thread and recent-file choices. An unknown command is not discarded: Baton asks whether to send it to the active harness as a prompt, so a built-in harness command stays usable. Enter sends it unchanged; `e` or Esc returns it to the composer for editing.

### 7.2 Session and model

| Command | What it does |
|---|---|
| `/help` | Show common paths; `/help all` opens the full command list |
| `/switch` | Pick a harness, then its profile, model, and effort for this thread; `/switch <provider>` opens that profile step and `/switch <provider> <model>` switches directly. `a` adds a configured ACP agent, `s` searches the ACP Registry, Enter imports an npx or uvx entry or installs a verified binary entry after SHA-256, and a new agent is marked `restart to load`. `BATON_ACP_REGISTRY_URL` selects the index and `BATON_ACP_REGISTRY_TOKEN` sends a bearer token to a private HTTPS or loopback registry; redirects stay disabled |
| `/model` | Pick a harness, then its model; the list covers that harness's whole catalog, and `/model <id>` sets the current harness directly. An ACP agent that advertises a model list receives the pick through its model option, and a pick the agent declines is reported and replaced on the thread by the model the agent kept |
| `/image` | Attach a local image to the next prompt on Codex, Claude, Grok, Cursor, OpenCode, Antigravity, or a configured ACP agent: bare `/image` opens a project image picker, `/image <path>` stages one directly, `/image paste` stages the clipboard image, and `/image clear` empties the list; Ctrl+V also stages a clipboard image when the terminal forwards it, and pasting one or more copied image files as paths stages each one up to the same four-image limit while a mixed paste stays text; the transcript draws a small half-block preview under each attached image; png, jpg, jpeg, gif, or webp, at most four and 20 MiB each; after a space, completion offers the project's image paths |
| `/file` | Attach a local non-image file to the next prompt on an OpenCode 2 single-harness thread: bare `/file` opens the project file picker in attach mode, `/file <path>` stages one directly, and `/file clear` empties the list; after a space, completion offers project file paths without whitespace; at most four, 20 MiB each |
| `/effort` | Pick a reasoning effort on Codex, Claude, Cursor, Grok, OpenCode, or a configured ACP agent; a model that reports its levels is offered only those levels (on OpenCode, its variants), so Codex `persistent` appears when the model advertises it or the harness lists no levels; a Codex turn replaces an effort the model does not list with the model default or the strongest listed level below it; an OpenCode turn drops a variant the model does not list with a notice and announces a read-back that differs; an ACP agent refuses a level it does not advertise and names the levels it does; `/effort default` clears it |
| `/mode` | Pick a permission mode for harnesses that support it: `default`, `acceptEdits`, `bypassPermissions`, or `plan`. An ACP harness applies an explicit mode before the prompt, and a failed default reset after a known non-default mode is refused |
| `/auth` | Pick a billing mode for any harness; `/auth codex` scopes it. Subscription saves the mode and starts that harness's own browser sign-in: `codex login`, `claude auth login --claudeai`, `cursor-agent login`, `grok login --oauth`, `opencode auth login` with its provider picker first, or Antigravity's ACP Google sign-in. API opens a source picker with `direct API key`, `Amazon Bedrock`, `Google Vertex AI`, `Vercel AI Gateway`, `Azure OpenAI`, and `third-party endpoint`, then a guided form that writes the recipe and saves the key in the OS keychain when available. Queries stay available during work; writes wait until it ends |
| `/profile` | Pick a named provider profile or return a harness to its default entry; a cooling row is labeled with its reset and refused, a signed-out row is labeled and an explicit pick clears the marker, and the picker opens on the next usable profile; `n` clones, `e` edits the key variable, inline key, endpoint, billing mode, or (for Codex) the native Codex profile, `r` renames, and `d` deletes a named profile in the scoped picker; a rename moves thread pins, native sessions, cooldowns, sign-outs, and the model cache, and deletion detaches native sessions so the next turn starts fresh; the banner and `/status` name the active profile |
| `/login` | Sign in to a harness with the same browser flows; pick one from the list or run `/login codex`. This writes no billing mode |
| `/logout` | Sign out of a harness with its own logout command; pick one from the list or run `/logout codex`. Antigravity removes its isolated token files. A successful sign-out clears every stored native session for that provider across threads, and other providers keep theirs. This writes no billing mode |
| `/orchestrate` | Switch modes, start a plan-only goal, or open recent runs; each worker checkout runs a trusted repository setup before its turn |
| `/goal` | Set, pause, resume, or clear the goal on every open harness thread in this project; the status bar shows elapsed active time, and new threads inherit the goal |
| `/settings` | Change the global default session mode, send shortcut, terminal bell, missed-run policy, theme, Vim composer mode, and old tool call retention, and inspect harness settings |
| `/theme` | Choose `auto`, `light`, or `dark`; bare `/theme` opens the settings theme row |
| `/keymap` | Rebind the global diff, palette, terminal, model, switch, thread, new-thread, and Vim composer mode keys with a key-capture picker; `ctrl+<letter>` accepts ASCII or Unicode letters |
| `/roles` | Inspect the four roles, models, and prompt sources |
| `/role` | Pin an empty thread to one role's prompt, harness, model, and effort; `/role off` clears the pin |

### 7.3 Navigation and project

| Command | What it does |
|---|---|
| `/threads`, `/open`, `/pin`, `/inbox` | List, open, pin, or triage threads; `/threads all` includes archived threads |
| `/sessions` | Browse recent Claude Code, Codex, Cursor, Grok, Antigravity, and OpenCode CLI sessions that are not in the local store yet; Enter imports the chosen session as a new thread and opens it, `/sessions claude`, `/sessions codex`, `/sessions cursor`, `/sessions grok`, `/sessions antigravity`, or `/sessions opencode` narrows the scan, and Esc closes |
| `/resume` | Alias for `/sessions`: browse recent provider sessions and import the chosen one as a new thread; `/resume claude`, `/resume codex`, `/resume cursor`, `/resume grok`, `/resume antigravity`, or `/resume opencode` narrows the scan, and Esc closes |
| `/remote` | Read a paired host over its socket; `/remote <pairing-url>` lists the threads the grant can see, Enter opens a thread's stored messages read-only, the last page for each pairing and thread is cached so reopening paints it before the refresh returns, a prompt sent while the page is loading is queued until it arrives, arrows scroll, `r` refreshes, `f` follows a running turn until it settles, a pending approval shows its summary and choices with `a` to allow, `d` to deny, and digits for any choice, a single-prompt question shows its options and a digit answers it, multi-prompt or custom questions name the `baton attach --answer` path, `i` opens a prompt composer and Enter sends it through `submit` with the operate scope, and the pairing secret is never printed |
| `/projects` | List registered and recent projects across the local store, grouped by repository root; shows trust and setup-command state, `t` opens a confirmation listing the exact setup and teardown commands, with when each section runs, before trusting, `u` untrusts, `s` runs a trusted config after its own confirmation and shows a live report, Enter opens the latest thread, and a project with no thread yet reports how to start one |
| `/snooze` | Hide this thread from `/inbox` for an hour, four hours, a day, a week, or until you wake it with `forever`; clear any snooze with `off`; a new failure or question after the snooze wakes it early |
| `/snippets` | Open a picker over prompt commands under `.baton/commands` or `--global` under `~/.baton/commands`; Enter inserts `/name `, `a` pre-fills the add command, and `d` confirms removal; a template expands `{{args}}` and `{{cwd}}`, a project command shadows a user command with the same name, a template that starts with `!` runs as a shell command, and a `description` or `label` frontmatter key becomes the label shown in the list |
| `/schedule` | Open the schedule view; `p` pauses or resumes the selected row, `d` removes it after a second press, and Enter opens its thread. `/schedule add` starts a thread, cron, and prompt form; a blank thread uses the current one |
| `/archive`, `/unarchive` | Hide a thread from the default lists and `/inbox`, or restore it; a running turn blocks the archive |
| `/tab` | Close the active tab without archiving its thread, or move it left or right; running or queued work refuses the close, and the last tab starts a new thread |
| `/new`, `/fork`, `/worktree`, `/worktrees`, `/task` | Start a thread, fork one through its latest answered turn, start from a git worktree, GitHub issue, or Linear identifier (`/task linear ENG-123`), or open a managed worktree; `/worktree <title> --repo <path> [--repo <path>]...` creates a multi-repository task folder and switches the thread into it; `/worktrees` opens a picker immediately and loads the list in the background with a `loading` header, then shows each branch, dirty or merged state, shipped marker, and path, Enter starts a new unsaved thread there, `s` switches the current empty thread into it, `n` renames the task branch across every checkout, `r` restores missing checkouts in a selected task folder and runs each restored repository's trusted setup again, and `c` cleans the selected eligible worktree; the list scopes to the current project by default and `p` toggles between that project and every project; `/task` without a number loads open GitHub issues and falls back to a clear notice when none can be read; after that list is loaded, typing `/task ` completes each open issue as `/task <number>` with its title. `/task linear` without an identifier opens the open Linear issues assigned to you, newest update first, and Enter starts the picked one without a second API request. A trusted `baton.json` setup runs in the new single-repository checkout, and `/worktree --repo` runs each repository's trusted setup in its own checkout in repository order, while an untrusted or changed config is skipped and a failed setup stops the later checkouts |
| `/move` | Move the current thread to an existing directory; clears every stored native session for that thread, restarts an open terminal in the new directory, and leaves the git index untouched |
| `/btw` | Open a side chat from this thread; the source thread is unchanged, and a Codex persistent effort is cleared for the side chat so a quick question does not run persistently |
| `/merge-back` | Append the side chat's new messages to its source as a redacted delta |
| `/files` | Pick a project file, insert its path or `path:line` (also `path:line:col`, `path(line,col)`, `path#L12`, and `path:12-20`, with an ASCII hyphen or an en dash in ranges), open it in your editor, or press Ctrl+P to preview it |
| `/preview` | Open a read-only project file snapshot with line numbers and scrolling; `/preview <path>[:line]` opens it directly, bare `/preview` opens the file picker, after a space completion offers project file paths including paths with spaces, and Esc closes |
| `/grep` | Search project contents, insert `path:line`, or open the match |
| `/find` | Search the conversation; the picker starts at the first match in the visible window |
| `/links` | List the file references the transcript already printed, including bare extensionless project files (`Podfile:12`, `ios/Podfile`) and paths with line or column suffixes, hashes, parentheses, or Windows roots; `/links [query]` filters by path, repeats collapse, the newest reference comes first, and Enter opens the selected file at its line; typing `/links ` completes the thread's printed paths, Tab fills the chosen path, and Enter opens the picker filtered to it |
| `/activity`, `/commands`, `/agents` | Inspect turns, tool calls, and subagent calls |
| `/usage`, `/context`, `/status`, `/turns`, `/limits` | Inspect usage with a scope and grouping picker (`/usage [this|all] [day|model|provider]` opens the matching report directly), plus context (including percent of the model-reported window, or an explicit unknown), status with effective and selected permissions, the provider default, host memory and disk availability, load per CPU, and the cached plan and window percentages, turn history, and live or stored rate-limit windows with the snapshot's age plus any banked reset credits with the next available expiry, where a harness without data says why and `r` refreshes any harness from the report, and `/limits <provider>` refreshes one harness directly; the composer warns at 80 percent with `/compact`, a finite USD spend limit warns once at 70 and 85 percent for the current limit and reset period, the window plus the latest usage persist with their model across restarts, with Claude reporting a window from its result frame, Codex reporting `modelContextWindow` in its token-usage event, and ACP harnesses reporting used tokens and size from `usage_update` |
| `/redeem` | Spend a banked Codex reset credit: `/redeem` or `v` in the limits report lists the available credits earliest expiry first, asks `Use this reset?` with the default on `No, go back`, sends `account/rateLimitResetCredit/consume` with a fresh idempotency key, refreshes the same profile binding after a reset and reports the remaining count, and maps every outcome and failure to Codex's message with a retry that reuses the idempotency key and credit id |
| `/memory` | Open Claude and Codex instruction files, project memory, any parent `CLAUDE.md` or `AGENTS.md` between the repository root and the working directory, and Codex fallback filenames from the user `config.toml` and a trusted project `.codex/config.toml`, at the working directory and its parents |

`/files` and `/grep` use `rg` when it is installed and fall back to `git ls-files` and `git grep` inside a repository. `/files` ranks an exact filename and an exact path end above longer filename prefixes, and when the 20,001-file inventory is capped and the live filter has no exact match it searches the full tree for that filter automatically. Ctrl+O opens the selected file in `VISUAL` or `EDITOR`. `/files`, `/preview`, and `baton open` accept `path:line`, `path:line:column`, `path(line,col)`, `path#L12` with an optional `C5` column or `-L20` range, and `path:12-20` or `path:12:5-18:10` ranges, with an ASCII hyphen or an en dash (U+2013) in every range, plus one trailing colon; a range opens at its first line, a zero column keeps the line, and a listed file whose name ends in one of those shapes opens literally. `/preview` resolves the path inside the project root, refuses a path outside it, decodes UTF-8 or UTF-16, refuses binary content, expands tabs, and strips terminal controls. It is a read-only snapshot capped at 2 MiB and 5,000 lines, so it never edits the file or changes the thread. `o` opens the real file in your editor, `r` reloads at the current line, and a thread switch closes the preview.

### 7.4 Review and recovery

| Command | What it does |
|---|---|
| `/checkpoints` | List checkpoints for this thread |
| `/review` | Review the latest turn diff, search it with `/`, and keep line notes |
| `/changes` | Every diff in this thread in one scrollable view; `/changes <turn>` filters one turn |
| `/plan` | Show the plan the current harness reported, with status and priority |
| `/diff` | Review a turn's recorded diff, falling back to a checkpoint against the working tree for an older turn; on a wide terminal the diff opens in the scrollable secondary pane |
| `/rewind` | Restore a turn and optionally the code; `--native` uses a Codex or OpenCode native rollback, and a rollback that cannot finish within 30 seconds fails with the reason (`BATON_NATIVE_REWIND_TIMEOUT_SECS` changes the deadline) |
| `/retry` | Retry a failed or unverified turn on the same harness |
| `/queue` | Inspect, send, edit, delete, reorder, or clear queued follow-ups; an in-progress edit is restored after a restart |
| `/compact` | Compact the conversation; opens a picker for native Codex or Claude compaction, or a local stored summary |
| `/voice` | Dictate a prompt or transcribe an audio file: `/voice` records from the microphone until Enter (Esc cancels), `/voice 30` stops after 30 seconds (1 to 240), and `/voice <path.wav>` transcribes an existing wav, webm, ogg, mp4, or mp3 file into the composer; local whisper.cpp handles wav, ogg, and mp3, while webm and mp4 need the configured OpenAI-compatible endpoint, and the audit row keeps the backend, audio size, and duration without the audio or the text |

### 7.5 Orchestration

| Command | What it does |
|---|---|
| `/orchestrate on`, `/orchestrate off` | Switch this thread between orchestrate and single mode |
| `/orchestrate --plan-only <goal>` | Preview the plan before workers start |
| `/workers` | List every dispatched worker in the current or last run. Enter opens that worker's own thread, even while it is still running; its reply and tool rows stream there as the harness sends them |
| `/multi` | Opens a harness picker, then fans one prompt across the chosen providers, or across isolated worktrees that each run a trusted repository setup. A prompt typed after `/multi` is kept while you choose |
| `/questions` | List open worker questions and open the worker thread to answer |
| `/runs` | List runs and open a report to settle, review, merge, ship, or archive |
| `/agents` | Inspect subagent calls, live and persisted; a Codex child row names its model and, when the app-server reports one, the configured effort as `model@effort` |

The orchestration view lists the coordinator and every planned worker as soon as the plan exists. While the coordinator works, its messages and the commands it runs appear in order: each message keeps its full text, and consecutive commands fold into one row such as `Ran 2 shell commands, ctrl+t expand` so the running detail stays quiet by default. Ctrl+T or a click on that row expands every command with its full text and switches the hint to `ctrl+t collapse`; the same key or click folds it again. When the run settles, the coordinator's messages and one collapsed count for each command run stay in the transcript, so the reasoning trail survives after the live block disappears. Click a worker row to open that worker thread. Baton reserves each worker's thread as soon as its worktree is ready, before the harness process starts when the store is available; otherwise the child reports its thread when it starts. A running worker row shows its elapsed time, and after one minute without a tool, message, or text event it also shows how long it has been quiet; a settled worker stops its clock. `/workers` can open a live harness thread without waiting for the run to finish. A worker tab pins its header above the transcript, so the Baton version, working folder, title, harness and model, permissions, and billing stay visible while the work scrolls. The handoff prompt opens the transcript as the worker's own input, followed by that worker's reply and tool rows, so a worker tab reads like a thread rather than a log of the whole run. The open worker thread shows its reply and tool rows as they stream. When the worker finishes, the stored transcript replaces the live state.

### 7.6 Git

| Command | What it does |
|---|---|
| `/git` | Open the git picker |
| `/git status` | Show branch, upstream, changes, and operation state |
| `/git commit [--staged] [message]` | Confirm and commit the repository or the staged index |
| `/git push` | Pick a remote and push without force |
| `/git checks` | List GitHub pull request checks or GitLab pipeline jobs |
| `/git pr [title]` | Preview and open a pull request, or a GitLab merge request on a GitLab origin |
| `/git review [action] [body]` | Use `approve`, `request-changes`, or `comment`; on GitLab, request changes posts a resolvable discussion |
| `/git merge [method]` | Use `squash`, `merge`, or `rebase` on the pull request or merge request |

### 7.7 Memory, skills, and settings

| Command | What it does |
|---|---|
| `/memory` | Open instruction files, Claude `@` imports, rules, auto-memory topics, parent `CLAUDE.md` or `AGENTS.md` files from the repository root down to the working directory, and Codex `project_doc_fallback_filenames` files from the user config and a trusted project `.codex/config.toml` at the working directory and its parents; a project import outside the project gets an `external` prefix and asks once per project before it opens; subagent memory folders from an agent's `memory: user|project|local` frontmatter; existing Claude settings files under Memory settings, including a platform managed settings file; a managed policy can lock auto-memory and make the toggle read-only |
| `/skills` | Pick a skill, insert its invocation, install, update, publish, or remove its project copy for Claude or Codex, disable it for this project, or browse a versioned skill registry with `s`; typing `/skills ` completes the scanned skill names, Tab fills the chosen name, and Enter opens the picker filtered to it; skills from other harnesses are listed read-only, including the active Antigravity profile's `config/skills` and `antigravity-cli/skills` folders, a Claude skill with `skillOverrides` set to `off` is hidden, and Claude plugin skills appear when the resolved `enabledPlugins` map enables their plugin, including a project or local plugin record matched from a linked worktree, the signed-in account's synced plugin bucket, and inline plugin folders |
| `/mcp` | List, add, remove, toggle, log in to, or sync MCP servers; stdio or remote HTTP entries, environment references, OS keychain `${secret:NAME}` references, a manage-secrets picker, and a disabled flag |
| `/init` | Create a starter `CLAUDE.md` project memory file |
| `/export` | Export the conversation |
| `/copy` | Choose an assistant reply to copy; `/copy 1` copies the latest |
| `/clear`, `/quit`, `/exit` | Clear the panels, or leave the session. A bare `/clear`, `/reset`, or `/new` sent to Claude through `baton exec` or MCP is refused because it resets the native session; start a new thread instead |

## 8. Orchestration

### 8.1 Plan

A coordinator receives the goal and returns tasks, or a reply-only plan for a follow-up question. Each task has a title, a provider, an optional model, an optional `id`, an optional `effort`, a `dependsOn` list of task ids or 1-based positions, and a self-contained prompt. Plans are capped at 16 tasks; a duplicate id, an unknown dependency, a self-dependency, or a cycle is rejected before any worker starts. A reply-only plan is `{"reply":"..."}` with no tasks. Baton settles it as a completed run with zero workers, stores the reply as the summary, and shows it in the thread. The TUI passes the previous orchestration answer into the planner, so a follow-up can refer to earlier work. A plan that contains both a reply and tasks is rejected. If the coordinator cannot produce valid JSON, Baton retries once and then falls back to one direct worker.

### 8.2 Workers

A worker starts in its own git worktree under `$BATON_HOME/worktrees/<short-run>/<task-slug>` on branch `baton/<short-run>/<task-slug>`. Workers run through the normal `baton exec` path. Tasks with no unmet dependency run in parallel; a task starts only after every dependency completes, and a failed or skipped dependency skips its dependents and leaves the run `partial` or `failed`. A worker that changes files commits as `baton worker: <title>`. Open a running worker with `/workers` to read its reply while the run continues.

If the source checkout is dirty, Baton asks first. Enter snapshots tracked and untracked non-ignored files into each worktree; `s` runs one harness in the live checkout; Esc cancels.

### 8.3 Reviewer

After each completed worker with a commit, the reviewer reads the task instructions, the full worker branch diff since its fork point, and the worker report, then answers with exactly one `APPROVE` or `REQUEST_CHANGES` verdict line. A worker with no commit has no review to run. A missing or repeated verdict fails closed as `request_changes`. A blocked task makes the run `needs_review`, and integration or shipping names the task and refuses. Integration and shipping also require the worker branch head to equal the commit recorded when the worker finished; a branch that moved after that commit is skipped and must be reviewed again. A re-review also reads the previous reviewer findings, so follow-up commits are judged against the earlier problems.

Set `"review": false` in `roles.json` to skip the reviewer. The `before_review` and `after_review` hooks run around the turn.

After a coordinator-planned run settles, the orchestrator role gets one read-only turn to write the user-facing answer. The answer is stored as the run summary and shown as the thread reply, with the run id and status below it. This spends one extra coordinator turn for a run with tasks. A reply-only run uses the planner reply and skips the extra turn. A `--plan-file` run skips the turn, and a cancelled run or a failed orchestrator turn keeps the planner summary. The answer never changes the run verdict.

### 8.4 Integrate

```sh
baton orchestrate --integrate <run-id>
```

Integration merges approved worker branches in plan order into a clean source checkout. It refuses a running or cancelled run, a dirty checkout, a worker waiting for input, an unapproved commit, or a conflict, and reports the affected files.

### 8.5 Ship

```sh
baton orchestrate --open-prs <run-id>
```

Shipping pushes each approved worker branch and opens one pull request or merge request against the source checkout's current branch. A running or cancelled run is refused before any push. Baton reads the forge from the origin URL: a GitHub origin uses `gh pr create`, and a GitLab origin uses `glab mr create`, with the worker branch as the source and the checked-out branch as the target. It is idempotent: merged tasks and recorded requests are skipped, and an existing request for the same branch is linked.

### 8.6 Follow-ups

Open a worker from the run report and send a follow-up. A turn that changes files commits that worktree and refreshes the run. A new commit clears the merge and PR markers and marks the review `pending`. In the TUI, a completed follow-up with a new commit starts the reviewer automatically when the reviewer role is enabled. A background worker follow-up starts it too; when another review is already running, the new request waits in a FIFO queue and starts when that review finishes. The result is recorded in the worker's thread, and the open report is updated only when it already shows that run. `baton exec -t` does the same for a worker answer and accepts `--no-review` to skip it. Press `r` in the report or run `baton orchestrate --review <run-id>` to re-review manually.

If a worker ends with `BATON_QUESTION: <question>`, the task and run become `needs_input`. Integration and shipping are refused until the worker thread is answered.

### 8.7 Roles and hooks

The four roles are orchestrator, planner, implementor, and reviewer. Each has a provider, model, optional effort, and a markdown prompt under `~/.baton/roles/<role>.md`. Override models in `~/.baton/roles.json`.

For a single-harness conversation, `/role <name>` pins one role to an empty thread, switches it to single mode, and applies its harness, model, effort, and prompt to each turn. This is separate from an orchestration run, which still splits the goal across planner, implementor, and reviewer turns.

Declared hooks run with a timeout: `before_plan`, `after_plan`, `before_implement`, `after_implement`, `before_review`, and `after_review`. A failing plan hook aborts the run. A plan-file run runs the same planning hooks around the loaded plan. `after_implement` runs before the commit for a completed worker, a worker that asks a question, and a follow-up commit. A failing implement hook fails the task before the commit. A failing review hook marks the review failed.

See [Set up Baton](setup.md) for defaults and complete `roles.json` examples.

### 8.8 Settle a stalled run

A run whose orchestrator process stopped, or a run created before ownership was recorded, can stay `running` with tasks that will never finish. Record a final status:

```sh
baton runs settle <run-id> --status cancelled
baton runs settle <run-id> --status partial --json
```

A run started by the TUI or another client can be watched without owning the store:

```sh
baton runs wait <run-id> [--timeout-seconds N] [--json]
```

It opens the store read-only, polls until the run leaves `running`, then prints the report. An id with no row yet is pending: the wait reports `starting` and times out instead of failing. `--timeout-seconds` defaults to 600 and accepts 1 to 3600. A timeout exits 1; the JSON form carries `timed_out: true` and the current status, and the text form prints the current status (`running` for a live run, `starting` for a pending id) and `timed out after Ns`. With `--json`, a readiness line goes to stderr so stdout stays one JSON object; a caller can use that line before it settles or inspects the run. Inside the workspace, `/runs` opens a run report. Press `x`, choose a status with the arrow keys, and press Enter to settle the run without leaving the app.

Statuses are `completed`, `partial`, `failed`, `cancelled`, `needs_review`, and `needs_input`. `completed` is refused unless every task completed and no turn is open. Every other status closes queued and running tasks, marks their open turns unverified, and writes the final status in one transaction. A run whose recorded owner process is still alive is refused unless you pass `--force`. A short run id works when it is unambiguous.

### 8.9 Shared directories

Large gitignored directories such as `node_modules` or `target` can be shared from the primary checkout. Create `baton.json` in the repository root:

```json
{
  "worktree": {
    "sharedDirectories": ["node_modules", "target"]
  }
}
```

Each listed directory that exists and is gitignored becomes a symlink in the new worktree. Edits inside a shared directory affect the primary checkout, so use it only for build output and dependency caches.

### 8.10 CLI examples

```sh
baton orchestrate --max-tasks 3 "Audit billing, add tests, update docs"
baton orchestrate --list
baton orchestrate --run <run-id> --json
baton orchestrate --integrate <run-id>
baton orchestrate --open-prs <run-id>
baton orchestrate --review <run-id> --task 2
baton orchestrate --archive <run-id>
baton runs settle <run-id> --status cancelled
```

### 8.11 Schedules

```sh
baton schedule add --thread <id> --cron "0 9 * * 1-5" --prompt "Check the failing tests"
baton schedule list --json
baton schedule remove <id>
```

Cron is five fields in UTC: minute, hour, day of month, month, and weekday. Each field accepts `*`, a number, a list, a range, and a step. `baton serve` checks due schedules every second, claims each tick with a compare-and-set so two schedulers cannot fire the same run, writes a `schedule.trigger` audit row, and posts the prompt into its thread. Start it with `baton host start` to keep schedules running after the terminal closes. A due schedule is skipped while its thread is archived, and the skip is logged. A schedule that fires adds an unread inbox notification with the expression; opening the thread marks it read. The turn phase remains the authoritative started/completed/failed state. A tick counts as missed only when at least one later occurrence was also due, so a host that scans ten minutes into an hourly tick still runs it. The default `schedule.missedRun` value `coalesce` fires one run for a missed tick and moves the row to the next future occurrence. Set `"schedule": { "missedRun": "skip" }` in `config.json` or pick `skip` for `schedule missed run` in `/settings` to advance past the missed tick without a run; the skip writes a `schedule.skip` audit row in the same transaction as the advance. An invalid stored expression is retried in an hour and is not recorded as a run. Manage schedules from the CLI while no host or TUI owns the store: `baton schedule add --thread <id> --cron "<expr>" --prompt "<text>"`, `baton schedule list`, `baton schedule pause <id>`, `baton schedule resume <id>`, and `baton schedule remove <id>`. `baton serve` accepts the same verbs without the `baton` prefix at its terminal, and `/schedule` opens a view where `p` pauses or resumes, `d` removes after a second press, and Enter opens the thread. `/schedule add` opens a three-field form for an optional thread prefix, the cron, and the prompt; a blank thread uses the current one. A paused row never fires, and resuming recomputes its next run from the current time so a long pause does not replay a missed tick. A host with stdin closed cannot use the terminal commands.

With `deleteOldToolCalls` on and a database over 1 GiB, `baton serve` also runs step retention. On startup and then every six hours it deletes tool calls and reasoning from threads idle for 30 days (2 days for an orchestration worker thread). Messages, answers, diffs, shell rows, failed tool calls, side chats, and threads with an active turn or queued task stay. A pass deletes in batches of 50, stops between batches when the setting turns off, records completion in `BATON_HOME/compacted-at-v2`, and reclaims free pages; turning it off stops deletion but does not restore anything. `/settings` exposes the same setting, `deleteOldToolCalls` writes it in `config.json`, and a locked policy wins over both. Baton's `/compact` already replaces the transcript, so there is no pre-compaction output left to expire.

## 9. Git delivery loop

### 9.1 Status, commit, push

`/git status` shows the branch, upstream, ahead and behind counts, operation state, conflicts, and every changed path. `/git commit` previews the exact paths and message before it commits. `/git push` picks a remote, names the ref and counts, and never forces.

### 9.2 Checks

`/git checks` reads the current request and lists every check with its bucket, state, and description. GitHub uses `gh pr checks`. GitLab uses the merge request pipeline and its jobs, including manual and allow-failure states.

### 9.3 Open a pull request

`/git pr [title]` previews the repository, base, branch, title, body, and HEAD. It rereads both remote branches and runs `gh pr create` or `glab mr create` only when they still match the preview.

### 9.4 Review a pull request

`/git review` opens Approve, Request changes, and Comment. Approve confirms and runs `gh pr review --approve` or `glab mr approve` only when the local HEAD still matches the request head. Request changes and Comment put `/git review <action> ` in the composer for the body. On GitLab, Request changes posts a resolvable discussion that blocks merge when the project requires resolved threads; Comment posts a non-resolvable note.

### 9.5 Merge a pull request

`/git merge` opens Squash, Merge, Rebase, and Cancel. The confirmation names the method and HEAD. The merge rereads the request and refuses a changed number, a non-open state, a conflicting state, or a moved head. GitHub uses `gh pr merge`; GitLab uses `glab mr merge --sha --yes --auto-merge=false`, where plain Merge uses the project merge method and Rebase means rebase before merge.

### 9.6 Safety rules

- No force-push.
- A push never sets or changes the branch upstream.
- No PR without a preview.
- No merge or review after the head moved.
- No commit while another thread has open work in the same worktree.

## 10. Memory and skills

### 10.1 Memory files

`/memory` lists Claude user, project, local, and rule files; Codex user instructions and overrides; project `AGENTS.md` and `AGENTS.override.md`; and the project auto-memory index and topics. Existing Claude settings files appear under Memory settings, including a managed settings file when the platform has one; Enter opens the file in your editor. A Claude `@path` import appears under its importing file as `L path` with `@-imported by`; imported files are openable like direct rows. A project import that resolves outside the project gets an `external` label prefix: the first Enter asks `y approve for this project | n decline | esc cancel`, the answer is saved for the project, an approved import opens like any other row, and a declined project keeps external imports closed without asking again. A user-scope import under the Claude config directory never asks, because those files are the user's own; the same applies to imports nested under a user-scope import. A Claude agent definition with `memory: user`, `memory: project`, or `memory: local` adds a Subagent memory row: `~/.claude/agent-memory/<name>`, `.claude/agent-memory/<name>`, or `.claude/agent-memory-local/<name>`. Enter creates and opens the folder. Subagent memory is part of auto memory, so turning auto-memory off shows a warning that it is inactive. Enter opens the selected file or creates it first. Auto-memory toggles Claude's `autoMemoryEnabled` setting. `/memory --settings` opens the picker on the Memory settings rows, and typing `/memory ` completes `--settings` so the flag needs no memorized syntax.

### 10.2 Skills

`/skills` reads the description from a skill frontmatter line, a folded (`>`) or literal (`|`) block, or indented continuation lines, including a value that starts on the next line with a dash; it lists skills discovered in the project's `.claude/skills`, `.codex/skills`, `.opencode/skills`, `.cursor/skills`, `.grok/skills`, `.kiro/skills`, `.factory/skills`, `.github/skills`, `.continue/skills`, `.trae/skills`, `.augment/skills`, `.codebuddy/skills`, `.openclaude/skills`, `.qoder/skills`, `.omp/skills`, `.prime/agent/skills`, `.dsh/skills`, `.qwen/skills`, and `.agents/skills` directories first, then the global Claude and Codex skill directories, then read-only roots for OpenCode and Muse under `$XDG_CONFIG_HOME` (`~/.config` when the variable is unset) and for Cursor, Grok, Kiro, Antigravity, Gemini, Droid, Pi, Copilot, Continue, Trae, Augment, ZCode, CodeBuddy, OpenClaude, Qoder, OMP, Prime, Hermes, DSH, Qwen Code, and the shared `~/.agents/skills` root under the user home or their own environment home (`$OPENCLAUDE_CONFIG_DIR`, `$HERMES_HOME`, `$DSH_HOME`, and `$QWEN_CONFIG_DIR`, `$QWEN_CLI_HOME`, or `$QWEN_HOME`); a project skill with the same name shadows the global one. Rows from read-only roots cannot be installed or published, so `i`, `u`, and `p` refuse them with a notice. Rows show the harness, whether the copy is project or global, and a description from the skill's frontmatter when one is present. Rows are grouped by harness with a source count, such as `Claude (3)` and `Codex (1)`. Enter inserts `$name` into the composer, `i` opens a destination picker listing every harness with its project skill folder plus the shared `.agents/skills` root, and installs the selected skill there, `u` runs the same picker to replace an existing copy from its global source, `p` copies a project skill into the user's global root for its harness without overwriting an existing copy, `d` removes a project copy after confirmation, and `x` disables or enables the selected skill for this project. A disabled row is marked `off` and Enter refuses it; the choice is stored per repository identity root, so linked worktrees share it. A Claude thread rewrites the final payload to `/name`; the stored transcript keeps `$name`. A `$name` on a blockquote line (up to three leading spaces then `>`) stays literal on submit and steer, so quoting a reply that names a skill does not dispatch it. Claude Code's `skillOverrides` map is read from the config dir's `settings.json`, the project's `.claude/settings.json` and `.claude/settings.local.json`, the repository root's `.claude/settings.local.json` when the working directory is below it, and the managed policy file: `off` hides a Claude skill from `/skills` and keeps its mention literal, while `on`, `name-only`, and `user-invocable-only` keep it listed and dispatchable, and a hand-edited file's comments and trailing commas are accepted. One unknown value or a boolean drops that whole file's map, as the CLI validates the map as one unit, and a later layer replaces an earlier value for the same name. Claude plugin skills from the config dir's `plugins/installed_plugins.json` are listed when the resolved `enabledPlugins` map enables their plugin; a Claude skill with the same name shadows one, and plugin skills ignore `skillOverrides`. The map is read from the config dir's `settings.json`, the project's `.claude/settings.json` and `.claude/settings.local.json`, the repository root's `.claude/settings.local.json` when the working directory is below it, and the managed policy file; a non-boolean entry deletes the lower-layer value for that plugin key, and a malformed or non-object map drops that whole file. A `project` or `local` plugin install record also applies from a linked worktree of the recorded repository after its `commondir` and `gitdir` backlink validate. Skills from the signed-in Claude account's synced plugin bucket are listed when its `.bucket-<organization>_<account>` marker and `manifest.json` exist, honoring `enabledPlugins` `<name>@synced: false`, `syncClaudeAiPlugins: false`, and `CLAUDE_CODE_ORGANIZATION_UUID`, `CLAUDE_CODE_ACCOUNT_UUID`, and `CLAUDE_CODE_OAUTH_TOKEN`; inline plugin folders from `commandOverrides.claude` `--plugin-dir` arguments and `CLAUDE_CODE_PLUGIN_DIRS` are listed too, honoring `<name>@inline`, manifest `defaultEnabled: false`, and managed plugin name locks. A root-sourced marketplace entry's own `skills` list replaces the plugin's skill folders. Press `s` to browse a versioned skill registry in the same picker: a filter narrows the index, Enter opens the destination picker and installs the registry skill into the chosen harness project folder, `u` runs the same picker to replace an existing copy, `g` opens the global destination picker and installs into the chosen harness's global root, `r` reloads the index, and Esc clears the filter or returns to the installed list. An orchestration task prompt may name an installed skill; the worker harness receives the native invocation, while the role contract before the task cannot trigger one.

`baton skills search [query] [--url <url>] [--json]` reads a JSON registry index from `--url` or `BATON_SKILLS_REGISTRY_URL`, ranks an exact name first, then a prefix, then a name or description match, and prints the name, version, and description. `baton skills install <name> [--harness claude|codex] [--project] [--update] [--json]` finds the exact entry, downloads its archive, verifies the required SHA-256, and installs into the project `.claude/skills` or `.codex/skills` root with `--project`, or the matching global root otherwise. `--update` requires `--project` and replaces an existing project copy with the registry version; a skill that is not installed there is refused. The registry browser in `/skills` maps the same action to `u`. A repeat is idempotent and reports `already_installed`. The index and archive URLs must use HTTPS or loopback HTTP; redirects are disabled, and the archive may contain only regular files and directories with relative paths, no `..`, at most 4096 entries, and at most 64 MiB expanded. A checksum mismatch changes nothing.

Install and update copy the whole skill directory through a staging directory. Symlinks and non-regular files are refused, the copy is capped at 2,048 files and 32 MiB, an existing project skill is never overwritten by install, and an update restores the old copy if the swap fails. Update replaces the project directory, so a file removed from the global skill is also removed from the project copy. Removal stages the project copy under a hidden name before deleting it, restores the copy if deletion fails, and never touches the global source.

### 10.3 Governed memories

`$memories` in a prompt expands Baton's governed project and global notes. The coordinator and every worker turn expand it through `baton exec`, and orchestration planning also expands the planner prompt before the coordinator starts. `baton memories` lists, adds, removes, or clears them for scripts.

## 11. MCP, host, and remote clients

### 11.1 Configure

`baton mcp` serves the local store over MCP stdio:

```json
{
  "mcpServers": {
    "baton": {
      "command": "baton",
      "args": ["mcp"]
    }
  }
}
```

Separately, `/mcp` manages the MCP servers Baton copies into harness configs. The registry is `~/.baton/mcp.json`. A server sets one transport: stdio with `command`, `args`, and `env`, or remote HTTP with `url` and `headers`. Every entry accepts an optional `enabled` flag that defaults to true. `/mcp add <name> <command> [args...]` adds a stdio server, and `/mcp add <name> --url <url> [--header Name=value]...` adds a remote server. Values expand `${NAME}`, `${NAME:-default}`, and `${env:NAME}` from the environment Baton runs in, in command, args, env, url, and header values. `${secret:NAME}` reads an MCP secret from the OS keychain; store it with `baton secret set NAME` from stdin or the `/mcp` manage-secrets picker (`s` sets, `d` removes), so the value never appears in argv or the registry. The registry keeps the reference and sync writes the expanded value into each harness config. A missing secret keeps the harness entry the previous sync wrote, like a missing environment variable. A missing variable, an empty command or url after expansion, both transports at once, args or env on a remote entry, headers on a stdio entry, a url that does not start with `http://` or `https://`, an invalid header name, an unsafe name, or `"enabled": false` skips that server and names it in the sync report. `/mcp toggle <name>` or the picker flips an entry between enabled and disabled and saves it. Server names start with a lowercase ASCII letter and use at most 48 lowercase letters, digits, `-`, and `_`. Keep keys in the environment and reference them here; sync writes the expanded value into each harness config, so that config holds the key and needs the same protection. A skipped entry that is not disabled keeps the harness entry the previous sync wrote. Claude receives a remote server as `type: http` with `url` and `headers`, Codex receives `url` and `http_headers`, Cursor receives `url` with `headers` in `~/.cursor/mcp.json`, Grok receives `url` and `headers` in `~/.grok/config.toml`, Antigravity receives `url` with `headers` in `~/.gemini/config/mcp_config.json`, and OpenCode writes every server under `mcp.servers`, with a remote entry as `type: remote` and a stdio entry as `type: local` with `command` as an argv array and `environment`. With `CLAUDE_CONFIG_DIR` set, the Claude state file is `$CLAUDE_CONFIG_DIR/.claude.json`; otherwise it is `~/.claude.json`. A malformed registry is reported as an error, and `/mcp` will not overwrite it. `/mcp login <name>` starts the harness-owned OAuth login for one enabled HTTP server by running the active thread harness's own command with the TUI suspended: `codex mcp login <name>` on Codex, `claude mcp login <name>` on Claude Code, `cursor-agent mcp login <name>` on Cursor, `grok mcp login <name>` on Grok, and `opencode mcp auth <name>` on OpenCode, so the harness performs discovery and the browser callback and keeps the token and its refresh. `/mcp sync` writes MCP servers to all six harness configs, while `agy mcp` has no login subcommand, so an Antigravity or configured-agent thread is refused for login with a notice naming the harness. Run `/mcp sync` first so the harness knows the server; a stdio, disabled, or unknown server is refused by name. Saves are atomic and write the file with mode 0600 on Unix.

For a remote agent, serve HTTP POST JSON-RPC on a loopback address with a private bearer-token file:

```sh
openssl rand -hex 32 > ~/.baton/mcp-token
chmod 600 ~/.baton/mcp-token
baton mcp --http 127.0.0.1:8787 --token-file ~/.baton/mcp-token
# or keep the token in the OS keychain: --token-keychain baton-mcp
```

The endpoint is `POST /mcp`. `DELETE /mcp` ends a session. `GET /mcp` opens a long-lived SSE stream with an initial `: connected` comment and a keep-alive every 15 seconds; it closes when the server shuts down or the client disconnects. `GET /health` answers a readiness object without a token. The bearer token comes from `--token-file`, a mode-0600 regular file, or `--token-keychain`, an account in the OS keychain. For several clients, `--token-registry` names a mode-0600 JSON file whose entries store a SHA-256 digest, a label, a scope, and optional project roots, so each token gets its own scope and revocation: remove the entry and send SIGHUP. The registry file holds no secret. For an OAuth client, `--oauth-issuer` names an authorization server, repeat it to trust several, and `--oauth-resource` names the public URL of this endpoint. Baton then serves `/.well-known/oauth-protected-resource`, lists every configured issuer, names the document in the 401 challenge, and accepts `RS256` access tokens from any configured issuer whose audience matches the resource and whose `scope` claim contains `read`, `operate`, or `admin`; each issuer keeps its own keys, so a key from one server never validates a token that names another. The scope claim decides what the token can call. Baton does not mint tokens, so the deployment needs an external authorization server. On Unix, SIGHUP reloads the token or the registry from the same source; an invalid replacement keeps the current set. A system without a keychain refuses `--token-keychain` and names `--token-file`.

A successful `initialize` returns an `Mcp-Session-Id` header. Send that header on every later `POST /mcp`. A missing id gets 400. An unknown or ended id gets 404. The server keeps at most 1,024 live sessions and answers 503 when full until a session ends, expires, or the server restarts. A session expires after 30 minutes without a request. Any accepted request refreshes it. An expired id gets 404.

The token file must be a regular file with mode 0600 and a value of 32 to 512 characters without whitespace. For HTTPS, add `--tls-cert <pem> --tls-key <pem>`. The key must also be mode 0600. A non-loopback bind needs either TLS or the plain-HTTP `--trusted-overlay`. You cannot combine the two flags.

Baton reads the token at startup. On Unix, replace the file and send SIGHUP to reload it without dropping the listener. An invalid file keeps the current token. On Windows, restart the server.

Add `--read-only` to hide `baton_fork`, `baton_send`, `baton_orchestration_settle`, and `baton_orchestration_start`, and to refuse queue clearing. Read tools, including `baton_queue` without `clear`, stay available. Use repeatable `--allow-tool <name>` instead to expose only the named tools. You cannot combine it with `--read-only`. An HTTP token can be restricted with repeatable `--scope read|operate|admin`; `--scope` requires `--http`, the highest repeated scope wins, omitting it keeps every tool available, and `--read-only` cannot be combined with it. Scopes combine with `--allow-tool`, which is an additional restriction. Read keeps read tools, operate adds `baton_fork` and `baton_send`, and admin adds queue clear and every HTTP-available mutating tool; `baton_orchestration_start` stays stdio-only. `baton_queue` stays visible to a read token, and `clear: true` is refused at call time. Repeatable `--allow-project <path>` also requires `--http`, canonicalizes each existing directory, and refuses `baton_send`, `baton_fork`, and queue clear for a thread outside those roots with `not_permitted`.

### 11.2 Tools

`baton_messages` returns the newest page of a thread's durable history by default (oldest first within the page), takes `before=<oldest message id>` to page back through earlier stored history, and returns `has_more` and `next_before` for the next cursor; the optional `live` object a socket client sees while a host turn runs appears only on the newest page. `baton_status`, `baton_threads`, and the status returned by `baton_wait` include `last_error_class` and `usage_limit_reset_at` (RFC 3339 UTC with milliseconds); a failed latest turn carries one of `usage_limit`, `provider_error`, `transport_error`, `permission_error`, `validation_error`, or `unknown`, only a usage-limit failure can carry a reset, the provider reset wins over a pinned or active profile cooldown, and a non-failed latest turn returns null for both. A missing thread returns `Thread <id> was not found.` `baton_wait` polls inside the call, never registers a background wake, returns no `next` or `wake` field, and a timed-out wait must be retried after a restart. The server exposes 20 tools: `baton_doctor`, `baton_status`, `baton_wait`, `baton_threads`, `baton_turns`, `baton_agents`, `baton_messages`, `baton_queue`, `baton_send`, `baton_search`, `baton_latest_diff`, `baton_processes`, `baton_orchestration_runs`, `baton_orchestration_report`, `baton_orchestration_wait`, `baton_orchestration_start`, `baton_orchestration_settle`, `baton_activity`, `baton_memories`, and `baton_fork`. `baton_threads` takes `all: true` to list every project and `archived: true` to list only archived threads, each marked with `archived_at`; the default list hides archived threads. `baton_orchestration_settle` records a verdict for a running run, closes its open tasks and turns unless the verdict is completed, and writes an `orchestration.settle` audit row in the same transaction; `--read-only` hides it. `baton_orchestration_wait` blocks until a run leaves running status or its `timeout_seconds` expires, then returns the status and, when settled, the report. It takes a positive `timeout_seconds`, defaults to 60, caps at 600, and returns `settled`, `timed_out`, and `waited_ms`. An id with no row yet is pending, so an expired wait reports `status: starting` instead of failing. It stays available on a read-only server. HTTP serves it on a worker thread with a read-only store handle, so other tools keep answering while it waits. The stdio server handles one request at a time, so this call blocks other tools until it returns. `baton_orchestration_start` is available only over stdio. It requires `confirm: true`, uses the role registry for the coordinator, implementor, and reviewer, ignores provider, model, and effort arguments, and waits for the settled report or its `timeout_seconds` cancellation. With `async: true` it returns the run id and `status: starting` after the request audit and leaves a detached `baton orchestrate --run-id` process running the run; `timeout_seconds` bounds only the synchronous wait. The MCP server permission mode applies to the run, including `bypassPermissions` when `baton mcp --yolo` was used, and the request audit digest records that mode. A synchronous start blocks other stdio tools until it returns; an async start returns immediately. A daily accepted-start budget can be set with `"mcp": {"maxStartsPerDay": N}` in `config.json` or `baton mcp --max-starts-per-day N`; N is 1 to 1000, and omitting the key or setting `0` in the config means no limit. The server counts accepted `orchestration.start_request` rows since 00:00 UTC and refuses later starts with a budget error. A malformed config refuses starts instead of silently disabling the cap. A retry starts a distinct run because there is no idempotency key; inspect `baton_orchestration_runs` first. The plan-file check does not defend against a concurrent local writer that swaps the file after validation.

The server only reads state, except for `baton_send`, which queues a follow-up for an existing thread, `baton_queue` clear, `baton_fork`, which creates a new thread and leaves the source unchanged, `baton_orchestration_start`, which starts a run only over stdio, including the async form, and `baton_orchestration_settle`, which records a verdict and closes open tasks and turns unless the verdict is completed. A queued follow-up runs after the current turn through the same durable queue the TUI drains; with no turn running it waits until the next turn. Every send writes a `queue.add` audit row with the actor recorded as `mcp_stdio` over stdio or `mcp_http` over HTTP, and a start request writes an `orchestration.start_request` row before the engine creates the run.

### 11.3 JSON streams

`baton exec --stream-json` and `baton orchestrate --stream-json` emit one compact JSON object per line. Events include provider and turn ids, text deltas, tool start and finish, approvals, provider questions, plan updates and removals, usage, and turn completion. Subagent start and finish events are also included. The stream ends with a `type: "result"` row.

A `plan_updated` row carries `entries` with `content`, `status`, `priority`, an optional `kind` (`items`, `markdown`, or `file`), and an optional `explanation`. A file plan also carries `uri`. The row carries the reporting `turn_id` when the harness supplies one. Item plans omit `kind` and `uri` to keep the original wire shape.

### 11.4 Start a host

```sh
baton serve [--stdio | --socket <path>]
baton native-host [--socket <path>] # Chrome native messaging bridge
baton host start [--json]            # detached host that survives the terminal
baton host status [--json]          # verified claim, pid, socket, and log
baton host stop [--json]             # signal the verified host and wait for shutdown
```

`baton serve` claims the local store for one host process. It runs provider and turn recovery and listens on `BATON_HOME/serve.sock` with mode 0600 until SIGINT or SIGTERM. On Windows the same endpoint is a per-user named pipe named from a hash of the user and home path, so the script, attach, and native host all agree on one address without a socket file. `--stdio` serves the spawner pipe instead. `--socket <path>` overrides the socket path or pipe name. `baton host start` spawns that host detached (under `setsid` on Unix or a detached process group on Windows), redirects its output to `BATON_HOME/serve.log` at mode 0600, waits for the endpoint, and prints the verified pid; the host keeps schedules firing after the terminal closes. `baton host status` exits 0 only when the claim is live and prints the pid, process start, socket, and log; a stale claim exits 1. `baton host stop` signals only the pid whose process start matches the claim, then waits for the endpoint and claim to clear. `host start`, `host status`, and `host stop` work on macOS, Linux, and Windows.

On shutdown, the host does the following:

1. Stops recorded provider children with a verified command and start identity.
2. Cancels the turns, tasks, and runs it owns with the `host shut down` reason.
3. Reports the worktrees it leaves in place.
4. Settles turns and runs whose owner process stopped.
5. Releases the claim.

Baton refuses a second host with exit code 3 and names the owning process. While a host is live, CLI clients exit 4 and name the owning pid and the `baton host takeover --pid <pid>` hint. `baton mcp` starts read-only instead and names the live host in its initialize instructions, so a hosted agent keeps its read tools. The TUI opens read-only, shows the same ownership line, and refuses to send a prompt or change the store.

### 11.5 Stdio protocol

`--stdio` accepts one newline-delimited JSON request per line. The response echoes `id`, and stdout carries protocol lines only:

```json
{"v":1,"kind":"request","id":7,"command":"status","args":{"thread":null}}
{"v":1,"kind":"response","id":7,"ok":true,"result":{"scope":"host","threads":2,"running_turns":0}}
```

`ping` returns `{"pong":true,"version":"0.4.404","protocol":1,"commit":"<build sha>"}` so a client can detect an older helper and ask for an update. `claim-info` returns the live claim row or `null`. `status` returns host-wide counts or counts for one `thread` id.

A malformed line or unsupported version answers `malformed_line` or `bad_version` with `id: null` and keeps the host alive. An unknown command answers `not_implemented`. Closing stdin stops the host and releases the claim. The [CLI reference](https://baton.openbrowser.me/docs/reference/cli) lists every stdio command.

`harnesses` lists every built-in harness and configured ACP agent with its auth state, current model, and effort support. `models` takes a provider and returns its merged static and cached catalog plus the current model. `efforts` returns the provider's effort values. These read-scope socket commands feed the extension's harness, model, and effort pickers.

`baton native-host [--socket <path>]` speaks Chrome's native messaging framing on stdin/stdout and forwards to the same host socket on every platform: a Unix socket on macOS and Linux, or a per-user named pipe on Windows. Chrome starts it from the manifest installed by the extension's `native/install.sh` or `native/install.ps1`, which register Chrome, Chrome for Testing, Chromium, Brave, Edge, Arc, and Vivaldi per user. For a one-command setup, `install-helper.sh` and `install-helper.ps1` at the repository root install the latest release, resolve the extension id, and register the host. Releases publish `.pkg`, `.msi`, and `.deb` installers once a Chrome Web Store extension id is configured; before then they publish the CLI archives and helper update feed only. On first use the bridge mints a revocable grant labeled `Chrome native host` and stores the credential in `BATON_HOME/native-host/credentials.json` at mode 0600, then adds it to extension requests. Revoke that grant with `baton grant revoke <id>`; the next request starts a fresh bootstrap. The bridge owns no turn, terminal, or transcript state, uses the same grants and audit log as other clients, and refuses a response over Chrome's 1 MB limit. The extension checks the release feed through `update-check` and applies a verified replacement through `update-apply`; both respect the managed policy update mode and feed URL. After a helper update or a local rebuild, the native host pings the live `baton serve` on connect; when that host reports a different build (or predates the build handshake), the native host stops only the claimed process and starts the helper's own build instead, so an older host cannot keep serving old code. A current host, an unanswered ping, or a host that does not stop keeps the existing connection.

### 11.6 Pair a client

At the terminal that started the host, run:

```sh
pair [--label <name>] [--scope <s>]... [--ceiling <mode>] [--project <path>]... [--expires-days N]
```

The command mints a grant and prints a `baton://local#grant=<id>&secret=<secret>` URL on stdout. It prints the grant id, scopes, and expiry on stderr. The URL fragment carries the secret. Treat the whole URL as a credential and keep it out of public logs.

| Option | Default | Effect |
| --- | --- | --- |
| `--scope <s>` | `read` and `operate` | Any `--scope` replaces both defaults. To list and answer approvals or questions, pass `--scope read --scope approve`. |
| `--expires-days N` | 30 days | Sets the grant lifetime. |
| `--ceiling <mode>` | `default` | Accepts `plan`, `default`, or `acceptEdits`. `bypass` is never grantable. |
| `--project <path>` | Every project | Restricts the grant to one absolute project root. Repeat the flag for several roots. A submit, a status read, a message read, or another interaction outside the allowlist answers `not_permitted`. |
| `--label <name>` | None | Names the grant. |

`renew <id> [--days N]` extends one live grant from the same terminal. It works while the host holds the store. A host with stdin closed keeps serving without host commands.

### 11.7 Manage grants

`baton grant list` shows each grant's scopes, ceiling, expiry, state, and label. It never shows the secret or hash. `--json` includes the stored project roots.

`baton grant renew <id> [--days N]` extends a live grant from now. It keeps the later of the stored and requested instants and leaves the secret file and hash unchanged, so a connected client keeps working. It refuses a revoked grant and writes a `grant.renew` audit row.

`baton grant revoke <id>` deletes the client secret file. Every later request answers `revoked`.

The host accepts only the same uid. Every socket request except `ping` verifies the grant and requires the scope its command needs:

| Scope | Commands |
| --- | --- |
| `read` | `claim-info`, `status`, `messages`, `approvals`, `questions` |
| `operate` | `submit` |
| `approve` | `respond`, `answer` |
| `trust` | `trust` |

A missing grant answers `unauthenticated`. A refused grant answers `not_found`, `bad_secret`, `revoked`, or `expired`. A granted command without the scope answers `not_permitted`. The host closes a different uid with `peer_uid`. The host deletes the socket on shutdown.

### 11.8 Audit log

`baton audit list [--limit N] [--json]` shows the append-only audit log. Each event records the actor, environment, target, action, scope, confirmation, payload digest, result, timestamp, and retention.

The target names what changed. A grant uses the grant id. A turn, MCP fork, or queue clear uses the thread id. An orchestration start request uses its request UUID, and other orchestration rows use the run id. An approval or question uses the provider request id. A git action uses the commit sha or pull request number. A memory uses the memory id or scope. A setting uses its key.

The table rejects updates and deletes. A grant mint or revoke commits with its audit row in one transaction.

| Event | What it records |
| --- | --- |
| `turn.submit` | Host engine. Scope `operate`. Thread id. Same transaction as the message and turn rows. The digest covers the thread, provider, model, and queue-drain flag, never the prompt. |
| `turn.submit_request` | Grant id. Scope `operate`. Thread id. Written before the engine starts for a socket submit. |
| `project.trust` | `local_cli` for the CLI, the TUI, or the grant id for a socket trust request. Scope `trust` for the socket. Project root. The digest covers the exact `baton.json` bytes. The audit scope stays `admin`, because trusting a project is an admin action; the socket grant still needs the `trust` scope. Same transaction as the trust row. |
| `approval.decide` | `tui` or the grant id. Scope `approve`. Request id, kind, decision, and chosen label. Written before the provider receives the answer. If the row fails, the provider receives a denial. |
| `question.answer` | `tui` or the grant id. Scope `approve`. Request id, prompt count, and chosen option labels. Baton counts free text but never commits it. If the row fails, the provider receives empty answers. |
| `question.cancel` | `tui`. Scope `approve`. Request id and prompt count, with the cause in the result column as `turnEnded`. Written when a pending question is dropped because its turn settled. |
| `git.commit`, `git.push`, `git.pr`, `git.review`, `git.merge` | `tui`. Scope `git`. Thread id and the commit sha, branch, pull request number, or merge method. A failed git command writes no row. If the row fails after the action, the notice says so. |
| `settings.write` | `tui`. Scope `settings`. Setting key. The digest covers the key and value. The notice reports a failed write after the setting saves. |
| `orchestration.start_request` | `mcp_stdio`. Scope `orchestrate`. Request UUID. Result `accepted`. Written after validation and role resolution, before the engine starts. Validation, read-only, and HTTP refusals write no row. |
| `orchestration.start` | `local_cli`. Scope `orchestrate`. Run id. Same transaction as the run row. |
| `orchestration.settle` | `local_cli` for normal completion or `baton runs settle`, `mcp_stdio` or `mcp_http` for MCP settlement, or `tui` for TUI settlement. Scope `admin`. Run id. Normal completion writes the terminal status and this row in one transaction. An operator settlement cannot be overwritten by a later normal completion. |
| `memory.add`, `memory.remove`, `memory.clear` | `local_cli`. Scope `settings`. Memory id or scope. Same transaction as the memory change. |
| `grant.renew` | `local_cli`. Scope `admin`. Grant id. A refused renewal writes no row. |
| `thread.fork`, `queue.clear` | `mcp_stdio` over stdio or `mcp_http` over HTTP. Audit scope `admin` (the action classification; an HTTP `operate` token may fork, while queue clear needs admin). Thread id. The stdio spawner or HTTP bearer is the confirming authority. |

Follow-up and TUI `/worktree` run completion, abandonment, `baton default` and `baton auth` config writes, and hand-edited config files remain unaudited.

### 11.9 Attach from another terminal

`baton attach --url <url> [--json]` sends one read-only `status` request over the socket. It prints the host scope, thread count, and running turn count. `--threads` lists the host's threads with their provider, working directory, and running turn count, filtered by the grant's project allowlist. `--retry <turn>` resends the stored prompt of one failed or unverified turn through the host engine with the operate scope, pinned to the thread's current harness, and refuses while the thread has open work, queued messages, or a native session that covers a later turn.

`--trust <path>` asks the host to trust that project's `baton.json` for the exact bytes on disk. The grant needs the `trust` scope, and the project must be inside the grant's allowlist. The host re-reads the config, writes the trust row and a `project.trust` audit row named by the grant in one transaction, and answers `not_found` when there is no config. A changed file needs another request.

`--thread <id>` reads that thread's status. `--messages` returns one page of its stored messages from a resume cursor. While a turn runs, the page also carries one optional `live` object with `streaming: true`, the provider, the model, the turn number, and the assistant text so far. The host publishes that partial text for standalone MCP readers too; the published copy is capped at 64 KiB, expires after two minutes without an update, and is cleared when the turn settles. The cursor is the last stored message id, so `--after <id>` resumes after a reconnect without repeating or skipping rows. `--follow` polls until the thread is idle and prints the live text when it changes, so a client can watch a turn without the TUI.

`--submit <text>` starts a turn on that thread through the host engine. If the thread has exactly one pending question and every prompt accepts the text, it answers that question instead and prints the request id; a question that needs option labels or several prompts still uses `--answer`. The host starts or reuses one engine for the thread's project directory and keeps it until shutdown. Attach never starts an engine in the client process.

A directory that is missing or not a directory answers `wrong_project`. A thread in bypass mode or above the grant ceiling answers `ceiling`.

`--idempotency-key <key>` reuses a retry key. Attach makes a fresh key when the flag is absent. The first accepted request stores its result in the `idempotent_requests` table. A repeat with the same key returns the stored body with `replayed` set and starts no second turn. Baton replays a stored result for seven days. After that, a retry starts a new turn. A raw socket `submit` must send `args.idempotency_key` as a non-empty string of at most 128 characters.

The socket request writes a `turn.submit_request` audit row named by the grant before the engine starts. The engine's own `turn.submit` row records the execution.

`--approvals` lists pending approval requests. Add `--thread <id>` to filter the list. `--respond <request> --choice <choice>` answers one with the `approve` scope and writes an `approval.decide` row named by the grant. A wrong or already answered request answers `not_found`. A repeated key returns the stored answer with `replayed` set.

`--queue` lists one thread's durable queued follow-ups with a stable id for each. `--delete-queue <queue-id>` removes exactly that row with the `operate` scope, writes a `queue.delete` audit row in the same transaction, and returns the stored result on an idempotency-key retry. A read grant can list the queue but cannot delete from it.

`--questions` lists pending question requests. `--answer <request> --answers '<json>'` answers one with the `approve` scope. Prefix a value with `@` to read a file. A file may be UTF-8, UTF-8 with a BOM, or UTF-16 with a BOM, so a PowerShell 5.1 export works without conversion. The JSON object maps each prompt id to a string or an array of strings. A question answer writes a `question.answer` row named by the grant and records option labels and counts only, never custom text.

The local socket and attach are available on macOS and Linux. Windows uses `baton serve --stdio`.

### 11.10 Take over a host

`baton host takeover --pid <pid>` reads the live claim, prints its pid and process start, and asks for `y` or `yes`. Confirmation replaces the claim and fences the old host out. It stops provider children recorded under the old host generation. It settles every open turn and running orchestration, releases the takeover claim, and leaves the store ready for a new `baton serve`.

A wrong pid, a changed claim, a dead owner, a held write lock, or a declined prompt leaves the claim in place. The command does not signal the old host process.

## 12. Command-line reference

### 12.1 Sessions and inspection

Global flags apply before or after a subcommand:

```sh
baton -C <dir>                    # working directory
baton -t <thread-id>              # target a thread
baton -p <provider> -m <model>    # provider and model overrides
baton --effort <level>            # reasoning effort where supported
baton --mode <single|orchestrate> # session mode for new work
baton --plan                      # read-only plan permission mode
baton --full-auto | --yolo        # accept edits, or bypass permissions
baton --claude-home <dir>         # override Claude config home
baton --codex-home <dir>          # override Codex config home
baton --cursor-home <dir>         # override Cursor config home
baton --grok-home <dir>           # override Grok config home
baton --limit <n>                 # list or output limit
baton --dry-run                   # inspect without running a turn
```

`--plan` is the read-only permission mode, `--plan-file` feeds a plan to orchestration, and `/plan` shows the plan a harness reported. Plan files, policy files, and custom command markdown accept UTF-8, UTF-8 with a BOM, or UTF-16 with a BOM.

Codex's workspace sandbox keeps `.git` read-only under `--full-auto`. A child turn can edit files, but `git add` and `git commit` fail with an `index.lock` permission error in a normal checkout and in a linked worktree. Codex 0.171 with `sandbox_workspace_write.writable_roots` fails the same way, so this is not a Baton setting. Commit through Baton's `/git` actions or orchestration settlement, or use `--yolo` for that turn; orchestration commits worker changes from the host, so a worker does not need git.

```sh
baton                              # fresh session
baton chat                         # interactive workspace (default)
baton new [title]                  # start a thread
baton --mode single                # one harness
baton -t <id>                      # open a thread
baton login <provider>             # sign in to a provider
baton logout <provider>            # sign out of a provider
baton default <provider>           # set the default provider
baton task <number>                # linked worktree for a GitHub issue
baton task --linear ENG-123        # linked worktree for a Linear issue
# In the TUI: /task linear ENG-123 # linked worktree for a Linear issue
baton threads [--json]
baton inbox [--json]
baton status [-t id] [--json]
baton activity [-t id] [--json]
baton turns [-t id] [--json]
baton agents -t <thread-id> [--json]
baton usage [--by day|model|provider] [--json]
baton search <query> [--all] [--json]
baton doctor [--json]
baton ps [--json]
baton serve [--stdio | --socket <path>]  # claim the store and serve the pipe or socket
# in the host terminal: pair [--label <name>] [--scope <s>]... [--ceiling <mode>] [--project <path>]... [--expires-days N]
baton attach --url <url> [--json] [--threads]  # read a paired host's status or thread list
baton attach --url <url> --thread <id> --queue [--json]
baton attach --url <url> --thread <id> --delete-queue <id> [--idempotency-key <key>] [--json]
baton host start [--json]           # detached host that survives the terminal
baton host status [--json]          # verified claim, pid, socket, and log
baton host stop [--json]            # signal the verified host and wait
baton host takeover --pid <pid>    # replace a live host after confirmation
```

`baton task` runs a trusted `baton.json` setup in its new checkout. A failed setup command stops the run, is audited, and makes `baton task` exit nonzero. If a live host owns the store, the task still reports the created worktree and marks setup skipped. `baton task --linear ENG-123 --json` reports `identifier`, `title`, `url`, `repo`, `path`, `branch`, `base`, and `setup`; the branch is `linear-eng-123`. A settled Linear issue is refused before a worktree is created.

In a directory with no threads, `baton status` still exits 0. The text form says `no thread in this directory yet. Run baton to start one.`, and `--json` keeps the usual shape with `thread_id: null`, `turn_count: 0`, and `next_action: "start a thread with baton"`. A failed latest turn reports `last_error_class` (one of `usage_limit`, `provider_error`, `transport_error`, `permission_error`, `validation_error`, or `unknown`) and `usage_limit_reset_at`. `--json` always includes both keys, with null where absent. The text form prints `error class: <class>` for a failed turn and prints `usage limit resets:` only when a reset exists, so a transport failure prints the class with no reset line. The reset is parsed from the provider error when present and otherwise falls back to the thread profile cooldown; a non-failed latest turn leaves both fields null, and a non-usage failure carries no reset.

`baton usage` prints one row per thread. `--by day` sums newest days first; `--by model` and `--by provider` sum alphabetically. `--json` emits schema version 1 with a `threads` array, or a `groups` array with `by` when grouping. A turn without a provider-reported cost is priced from `~/.baton/usage-pricing.json`, a compact index of the LiteLLM `model_prices_and_context_window.json` table refreshed in a short-lived child process once a day (or from `BATON_USAGE_PRICING_URL`), with bare names preferring the model maker's price and `alias_of` chains resolving to their target. Estimates print with a `~` prefix (`~$0.03`) and set `cost_estimated: true` in JSON, while a provider-reported cost (including zero) prints as-is; an unlisted model stays unpriced.

### 12.2 Turns and execution

```sh
baton chat [--ssh <host>] [--thread id] [--mode single|orchestrate] [prompt]
baton exec -p <provider> [--effort level] [--timeout seconds] [--no-handoff] [--yes] [--json | --stream-json] "prompt"
baton exec --ssh <host> [flags] "prompt"
baton spawn [--ssh <host>] [-p provider] [--json] "task"
baton exec -t <worker-thread> [--json] [--no-review] [--no-handoff] [--yes] "answer"
baton exec -t <thread> --preview-handoff "prompt"
baton spawn [-p provider] [--json] "task"
baton resume [-t id] [--fork] [--print] [--force]
baton fork [-t id] [--turn n] [--native] [--json] [title]
baton rewind [-t id] --turn N [--native] [--json]
```

`baton fork` without `--turn` stops at the latest terminal turn that has an assistant reply. A failed or interrupted tail with only a user prompt is left out, terminal output recorded after the cutoff stays out of the copy, and an open turn refuses the fork. `--turn N` names a cutoff explicitly. `baton exec --timeout <seconds>` stops the turn after that many seconds and exits with a timeout result; the default `0` waits indefinitely, so an orchestration worker is not cut off at five minutes. `baton exec --ssh <host>` runs the turn through the remote host's own Baton. The local process forwards stdio and the remote exit code, never opens the local store, and does not reap local processes. `baton spawn --ssh <host>` does the same for a remote worker: the remote Baton creates the worktree, runs the task, and returns the remote worker JSON. The remote host needs `baton` on its non-interactive PATH; set `BATON_SSH_BATON` to name a different remote executable. Baton forwards the working directory unless `-C` names another path, so that path must exist on the remote host. The user, port, and identity come from the SSH config; `BATON_SSH_CONFIG` passes a non-default config with `-F`. Baton also sets `ServerAliveInterval=15` and `ServerAliveCountMax=3`, so a dead network or remote host fails the command instead of leaving the terminal waiting. The remote shell must be POSIX. A remote turn's provider children belong to the remote Baton, so local `baton ps` and shutdown cannot see or reap them.
`baton chat --ssh <host>` opens the full TUI on the remote host over an SSH pseudo-terminal. The local process opens no store; the remote store and host claim own the work. It forwards `--thread`, `--provider`, `--model`, `--effort`, `--mode`, the permission flags, the harness home overrides, and an optional prompt after `--`. The local working directory is forwarded as `--cwd` unless `-C` names another path, so that path must exist on the remote host. The command needs an interactive terminal because the remote TUI needs one.

### 12.3 Orchestration

```sh
baton orchestrate [--max-tasks N] [--plan-file path] [--run-id uuid] [--plan-only] [--progress | --stream-json | --json] "goal"
baton orchestrate --list [--all] [--json]
baton orchestrate --run <run-id> [--json]
baton orchestrate --review <run-id> [--task N] [--json]
baton orchestrate --integrate <run-id> [--task N] [--json]
baton orchestrate --open-prs <run-id> [--task N] [--json]
baton orchestrate --archive <run-id> [--json]
baton runs wait <run-id> [--timeout-seconds N] [--json]
baton runs settle <run-id> --status <status> [--force] [--json]
baton worktrees [--ssh <host>] [--json] [--run <id>]
baton worktrees --clean [--force] [--run <id>] [--ssh <host>]
baton worktrees create <title> --repo <path> [--repo <path>]... [--branch <name>] [--json] [--ssh <host>]
baton worktrees ship <folder> [--json] [--ssh <host>]
baton worktrees pr <folder> [--json] [--ssh <host>]
```

`--run-id` accepts a canonical UUID for an async start that must return the id before its row exists.

### 12.4 Data and maintenance

```sh
baton files [query...] [--ignored] [--json]
baton open <path[:line]> [--print]
baton grep <query> [--case-sensitive] [--word] [--regex] [--json]
baton memories [add|remove|clear] [-C path] [--json]
baton grant list [--json]
baton grant renew <id> [--days N] [--json]
baton grant revoke <id> [--json]
baton audit list [--limit N] [--json]
baton checkpoints <thread-id>
baton queue [-t id] [--clear] [--json]
baton move <path> [-t id] [--json]
baton auth [provider] [subscription|api]
baton secret check [--json]
baton policy check <file> [--json]
baton policy sign <file> --key <key.pem> --url <url>
baton policy show [--json]
baton roles [--json]
baton diff <id> [turn]
baton restore <id> <turn> [--force]
baton import [--dry-run]
baton mcp [--read-only | [--allow-tool <name>]...] [--max-starts-per-day <N>] [--scope read|operate|admin]... [--allow-project <path>]... [--http <addr> (--token-file <path> | --token-keychain <account> | --token-registry <path> | --oauth-issuer <url>]... --oauth-resource <url>) [--tls-cert <pem> --tls-key <pem> | --trusted-overlay]]
baton bench startup [--json] [--repeat N]
baton completions <shell>
baton update
```

`baton move <path>` moves the thread selected by the global `-t/--thread` flag, or the newest thread in the current directory when the flag is absent. The path must be an existing directory; Baton canonicalizes it before storing. The command refuses a thread with open work, a missing thread, and a missing or non-directory path, and it clears every stored native provider session for the moved thread. `--json` emits schema version 1 with `thread_id`, `cwd`, and `cleared_sessions`. The thread's stored project root follows the new directory (the repository identity root, or the directory itself outside Git), so `baton projects` and the `/projects` picker group the thread under the new project.

`baton import` scans the Claude Code and Codex transcript directories (including Codex's sibling `archived_sessions` folder and `rollout-*.jsonl.zst` archives, decompressed under a 64 MiB output budget), the Cursor transcript and chat metadata directories, the Grok session store, the Antigravity CLI and IDE transcript directories under the Gemini home, and the OpenCode session database for sessions the store does not have yet and adds each one as a thread with its messages; `--dry-run` lists them without writing, and `--limit` selects the newest sessions still missing from the store after it removes the ones already present. Inside the TUI, `/sessions` scans the same stores from a picker, and Enter imports the chosen session as a new thread and opens it. The browser workspace runs the same local session import when it connects, opens imported threads from a keyboard-first sidebar and command palette, and reports discovered skills, harness settings, and adopted MCP server names. Page snapshots are marked untrusted and carry prompt-injection signals, with secrets redacted before display. Its optional OpenBrowser section detects the CLI, runs the documented install paths only on request, verifies the result, and links to the repository without auto-starring. An imported thread's title skips leading injected context blocks such as `# AGENTS.md`, `<environment_context>`, and `<system-reminder>`, so the title names the first real request instead of a tag. An imported Claude thread starts with the last context usage its transcript reported, so `/context` shows that occupancy (`context window: ... used`) before the first Baton turn. `--cursor-home` and `--grok-home` apply to both paths; the Antigravity scan reads `GEMINI_HOME` when it is set.

### 12.5 Exit codes

| Code | Meaning |
|---|---|
| `0` | The command finished. A query that finds no threads or no work still succeeds. |
| `1` | A runtime failure: a provider error, a missing repository, an unreadable store, or a failed turn. |
| `2` | A usage error: an unknown flag, a missing command argument, or a missing `exec` prompt. |
| `4` | A live host owns the store and this CLI command does not have its host identity. Start the command after the host stops, or use the printed `baton host takeover --pid <pid>` hint. `baton mcp` starts read-only instead. |
| `130` | Interrupted. A cancelled orchestration exits 130; a process killed by Ctrl+C/SIGINT reports signal 2, which shells show as 130. |

Machine output stays on stdout and progress stays on stderr, so a pipeline can parse `--json` without filtering log lines. The TUI itself does not use exit codes for turns; Ctrl+C interrupts a turn and a second idle Ctrl+C exits. A TUI that finds a live host claim starts read-only and shows the same owner line instead of exiting.

## 13. Configuration and storage

### 13.1 Files

- `~/.baton/baton.sqlite`: threads, provider sessions, message mirror, turns, queued follow-ups, review notes, checkpoints, usage, rate-limit snapshots, subagents, and verified process records. A store created by Baton uses incremental auto-vacuum, so a transcript compact or rewind returns deleted pages. A store created by an older version keeps its existing setting.
- `~/.baton/config.json`: explicit overrides for providers, default mode, schedules, and settings. Written with owner-only permissions on Unix. Every config write transaction takes a per-home `config.lock` lease on Unix and Windows, so two Baton processes cannot drop each other's change; a lease that stays busy for five seconds reports `config_lock_busy`. Reads stay unlocked.
- `~/.baton/roles.json` and `~/.baton/roles/<role>.md`: role models and prompts.
- `~/.baton/worktrees/`: managed orchestration and thread worktrees.
- `~/.baton/model-cache/`: the last full model list for each harness.
- Baton reads Claude and Codex settings plus OpenCode's model setting from their global and project-level files.
- `~/.baton/commands/<name>.md` and `.baton/commands/<name>.md`: reusable slash commands whose body expands `{{args}}` and `{{cwd}}`. A body that starts with `!` runs through the shell path instead of the harness. `~/.claude/commands` and `.claude/commands` are also read, and a project file shadows a user file with the same name. `/snippets` opens a picker over the `.baton` and `.claude` command files. Enter inserts `/name `, `a` pre-fills `/snippets add `, and `d` confirms removal of a `.baton` file; a `.claude` command is never deleted. `/snippets list` prints the same list as text, and `--global` selects the user file for add and remove. A command file may open with a `---` frontmatter block; a `description` or `label` key there becomes the label shown in the `/snippets` list, and the block is stripped before the body runs.
- `baton.json` in a repository root: optional shared worktree directories.

### 13.2 BATON_HOME

Set `BATON_HOME` to relocate Baton's data directory, including configuration, database, roles, model cache, and worktrees. Checkpoint refs remain in each project repository. This is useful for isolated tests and for keeping work and personal state apart.

### 13.3 Permission modes

| Mode | What it allows |
|---|---|
| `default` | The harness asks before sensitive actions |
| `acceptEdits` | File edits are accepted; shell commands still ask |
| `bypassPermissions` | No permission checks; use only in trusted work |
| `plan` | Read-only; the harness proposes a plan |

Baton passes these modes to Claude, Codex, and ACP harnesses. An ACP harness receives the matching session mode before the prompt. When an explicit non-default mode cannot be applied, the turn is refused before the prompt. The default mode proceeds when no non-default mode is known to be active. If Baton knows the session ran in a non-default mode and the default reset fails, the turn is refused. OpenCode keeps its own permission flow.

A machine-wide managed policy can cap every mode and lock settings. Put a JSON policy at `/etc/baton/policy.json` on Linux, `/Library/Application Support/Baton/policy.json` on macOS, or `C:\ProgramData\Baton\policy.json` on Windows, or point `BATON_POLICY_FILE` at one for a portable install. `limits.maxPermissionMode` sets the highest mode `/mode`, `--yolo`, and `--full-auto` may use. A request above the cap is refused with the organization name and the cap, a stored thread starts at the cap instead, and `/mode` marks capped rows as managed. `settings` manages `defaultMode`, `notificationsBell`, `scheduleMissedRun`, `autoMemory`, and `deleteOldToolCalls`. A locked `autoMemory` enforces the value for Claude turns Baton starts and makes the `/memory` toggle read-only; an unlocked one supplies a default until the user writes the setting. A Claude session started outside Baton is not covered. `"locked": true` enforces the value: `/settings` marks the row, refuses a change, and new sessions created without an explicit mode, plus `/new` and the host schedule scan, use it. `"locked": false` supplies a default that the user can override; once the user writes the setting, their config wins. `baton new --mode` keeps its explicit mode, and `/task` starts single-harness unless the user config or policy supplies a different default mode. The policy is read at startup; an unreadable, invalid, unknown-key, or symlinked file stops Baton instead of running without it. `BATON_POLICY_FILE` is used only when no platform policy is installed; if both are present, Baton refuses to start. `limits.allowedProviders` lists the built-in harnesses that may start a turn; absent means every harness. When set, configured ACP agents are denied unless `limits.allowConfiguredAgents` is true. `/switch` and `/multi` mark and refuse a denied harness, the planner sees only allowed harnesses, and every turn path, including exec, attach, MCP send, and orchestration workers, refuses a denied thread before the harness starts. `limits.allowRemote: false` refuses `serve`, `attach`, grants, MCP HTTP, detached host start, and every `--ssh` command; the local TUI and local CLI stay available. `limits.updates.mode: "off"` refuses `baton update`; `"auto"` or an absent mode leaves the updater available. `limits.updates.feedUrl` points at a JSON manifest with one archive for this target. `baton update` verifies the manifest URL, archive SHA-256, and the new binary's `--version` before replacing the Unix executable; Windows keeps using the installer. Without a feed, the updater keeps using Homebrew or Cargo. `limits.keymap.bindings` replaces the built-in key bindings, and `"locked": true` makes `/keymap` read-only and ignores the user `keymap` config; an empty `keymap` object is refused. `baton policy check <file>` validates a policy and `baton policy show` prints the installed source, fingerprint, organization, cap, locked settings, keymap lock, and policy bindings; on a pointer file `baton policy check` downloads and verifies the remote document as a draft without reading or writing the saved copy. The file must not contain secrets. A policy can instead point at a signed remote file: `remote` replaces `settings` and `limits` with `{"url": "https://it.example.com/baton.jwt", "publicKeys": ["-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----"]}` and an optional `"required": false`. `baton policy sign <file> --key <key.pem> --url <url>` signs a valid local policy with an Ed25519 PKCS#8 PEM key (`openssl genpkey -algorithm ed25519 -out key.pem`, then `openssl pkey -in key.pem -pubout`) and prints the token to publish at that `https` URL. Baton downloads the token at every start, requires the `baton-managed-policy+jwt` type, an Ed25519 signature from a pinned key, and an `aud` equal to the URL, applies its claims, and saves the verified token in `BATON_HOME/managed-policy.jwt`. When the download fails or does not verify, the saved copy applies; with no usable copy a required pointer stops Baton, while `"required": false` applies the pointer itself and restricts nothing. A key that is not an Ed25519 PEM is skipped so a typo in a newly added key leaves the other pinned keys working, and redirects, non-200 answers, and bodies over 1 MiB are refused.

### 13.4 Roles

Roles choose the harness, model, effort, and prompt for planning, implementation, and review. Hooks are global declarations in `roles.json`. `/roles` shows the resolved rows. `baton roles --json` exposes the full registry.

`/role <name>` pins one role to an empty thread, switches it to single mode, and applies that role to every turn; `/role off` clears it.

### 13.5 Harness config

`baton auth <provider> subscription` from an interactive terminal saves the mode and starts that harness's browser sign-in; a script or pipe prints the handoff instead. Baton reads Claude settings, Codex config, and the OpenCode model setting. A key resolves from the OS keychain when the entry names a keychain account, then `~/.baton/config.json`, then the harness config, then the environment. `baton secret check` names the winning source for every harness without printing the key. `~/.baton/config.json` supplies provider overrides, including API keys and, for Grok or Antigravity, a custom endpoint. Keys can also come from the environment or the Claude or Codex config. An explicit `config.json` value wins. `/auth` shows which key variable Baton will read. For API billing, the source picker saves the key in the OS keychain when one is available, such as macOS Keychain or Linux Secret Service, and writes only an account reference into the provider entry. If the keychain is unavailable, the key stays inline with a notice. The picker also writes the endpoint and any gateway variables into the same entry; an Amazon Bedrock entry stores `CLAUDE_CODE_USE_BEDROCK=1`, the AWS region, and an optional `AWS_PROFILE` because it uses the AWS credential chain. A Google Vertex AI entry stores `CLAUDE_CODE_USE_VERTEX=1`, the Google Cloud project, and the region for Claude Code, or `GOOGLE_GENAI_USE_VERTEXAI=1`, `GOOGLE_CLOUD_PROJECT`, and `GOOGLE_CLOUD_LOCATION` for Antigravity.

Baton's host exposes browser-surface sign-in and install commands (`auth-login` and `harness-install`) behind a settings or operate grant: they run the harness's own login, open the sign-in page or show the device code, and write subscription mode when the sign-in finishes. When a harness is missing, the host can install it from the harness's official installer for macOS, Windows, or Linux and reports success only after the installed binary answers. The guided extension setup screen that calls these commands ships separately.

Antigravity uses an isolated profile under `~/.baton/antigravity/gemini`. Baton links the global `AGENTS.md`, `GEMINI.md`, `config/skills.json`, and `config/mcp_config.json` files into the profile, plus the `config/rules`, `config/skills`, and `antigravity-cli/skills` folders. A nonempty profile-owned file or folder is left unchanged, an empty harness placeholder is replaced, and Windows copies instead of linking.

Codex rate limits also show a gateway or workspace spend cap when the account reports one, including the USD or credit unit, used and limit amounts, remaining percent, reset, and whether the cap is reached. When the plan holds banked reset credits, `/limits` shows the count and the next expiry from available credits and `/status` shows the count; `/redeem` or `v` in the limits report lists the available credits and spends one after a confirmation that defaults to No, sending `account/rateLimitResetCredit/consume` with an idempotency key, keeping the key for a retry after a failed request, and refreshing the same profile binding's limits after a reset; a sparse update keeps the count for the same profile and native Codex binding and never carries it to another binding. Each profile and native Codex binding keeps its own stored snapshot, so one binding never overwrites another. Deleting a profile removes its stored snapshot and renaming it moves it, so a recreated name never inherits the old account's limits. A credit-only reply updates the count without replacing the cached quota windows or their report time, and a newer live quota snapshot that omits credits keeps the saved count.

When an ACP turn fails with a rate, usage, or quota limit that names a reset, Baton records the reached window under that harness's own name before the failure and retries that prompt once at the reset. A configured agent keeps its own window and does not cool a built-in profile; only a built-in harness records a profile cooldown. The reset can come from `retry-after-ms`, an RFC3339 `resets at`, `retry after` seconds, or a `resets in`, `retry in`, or `try again in` duration such as `1h 30m`. A reset more than 31 days away, a billing or entitlement refusal, and a limit with no reset stay a plain failure, because there is nothing useful to wait for. A whole ACP reply that is one short limit notice fails the turn instead of reading as an answer.

For a subscription login, `/limits` runs `agy usage --json` with a private copied credential and shows every Gemini and Claude/GPT quota window. API-key billing has no account quota. The command requires Antigravity 1.5.22 or newer.

A Claude subscription read calls the account usage endpoint with the token from the Claude Code login, so `/limits` shows the five-hour and seven-day windows, the used percentage, and the reset time with a countdown; API-key billing has no subscription window. A Grok subscription read calls the CLI billing proxy with the session from `grok` login, so `/limits` shows the weekly credit percentage and any monthly budget. A Cursor read uses the session from `cursor-agent` or the Cursor app and calls the dashboard summary, so `/limits` shows the billing-cycle plan percentage plus the Cursor-models, other-models, and on-demand pools. OpenCode has no account quota, so `/limits` runs `opencode stats` and shows local sessions, messages, days, input and output tokens, cache reads and writes, and total cost.

`commandOverrides.<provider>` replaces the program a built-in harness launches. The value is an array of the program and its leading arguments, spawned directly and followed by Baton's own arguments; nothing runs through a shell. `["/opt/wrappers/agy", "--profile", "work"]` under `antigravity` runs that wrapper for both the chat and the `usage` read instead of `agy`, an entry under `codex` runs that wrapper for `app-server` on every spawn path, including fork, resume, and compact, an entry under `claude` runs that wrapper for every turn, an entry under `opencode` runs that wrapper for the server and the `stats` read, and entries under `cursor` or `grok` run that wrapper for their status check or ACP server. An empty array, an empty program, a control character, or a shell metacharacter in the program name is ignored, and the built-in command stays.

`contextWindows.<provider>.<model>` supplies an exact context window for a harness that does not report one. `/context` shows it as `configured`, and a model-reported window always wins. Values must be positive integers at most 100,000,000; a malformed, zero, negative, or oversized value is ignored without rejecting the rest of the config. The lookup uses the thread's effective model, including a `defaultModels` fallback, and counts only usage recorded for that provider and model.

An OpenCode shell tool row shows its command and the last non-empty output line, with a line count when the output has more than one, read from the completed tool part. OpenCode 1.19.6 does not stream shell output, so the tail appears when the command finishes rather than while it runs.

An OpenCode file tool row names its operation when the result carries a patch, a status, or a provider `exists` flag: a `write` shows `created` when `exists` is false and `updated` when it is true, a statusless single-file `edit` with a non-empty `oldString` shows `updated`, and a provider `filediff` or `diff` supplies the path, line counts, and the review diff. The called input keeps only the path and `oldString`, not the file content, and a metadata object that describes the edited files wins over an unrelated top-level object. A failed edit keeps its path without claiming an update unless explicit result metadata names one, and a legacy called frame feeds the completion cache without publishing its raw arguments.

`/switch` lists the built-in harnesses and any configured ACP agents. Press `a` to add one: the form writes a name, a command, space-separated arguments, and an optional model to `~/.baton/config.json` under `agents`. The command is spawned directly and must speak ACP; shell metacharacters are refused. The new agent appears in `/switch` after the next Baton start. The current TUI marks it `restart to load` and refuses to switch to it. Add environment variables or arguments with spaces in `config.json` directly.

A provider can hold several named auth entries. Put them under `profiles.<provider>.<name>`, select one with `activeProfiles.<provider>`, and switch with `/profile`; inside the scoped profile picker, `n` clones the selected row into a new profile, `e` edits the key variable, inline key, custom endpoint, billing mode, or (for Codex) the native Codex profile, `r` renames the selected named profile, and `d` deletes it after confirmation. The editor also opens on `default`, masks an inline key, refuses a key variable with characters outside ASCII letters, digits, and `_`, or a URL that is not absolute `http` or `https`, and is refused while work runs. The mode row opens a subscription or api choice. Subscription writes the row. Api opens the same guided source picker as `/auth`, scoped to that row, so the key, endpoint, and source land on the selected profile; the direct writer still refuses api without a key and an endpoint recipe without an endpoint. A rename moves the config entry, global choice, profile-specific `defaultModels` entry, matching thread pins, native sessions, and model cache. Deletion moves matching thread pins to the provider entry, detaches native sessions opened under that profile (they are invalidated on the next turn), removes its model cache, and drops its profile-specific `defaultModels` entry. The provider entry stays the default, `/profile <provider> default` returns to it, and the model cache keeps one file per provider and profile. Each thread pins the profile it first used for a provider, so the global choice affects new threads while an existing thread keeps its account; `/profile` retargets the current thread. A `defaultModels` entry keyed `<provider>/<profile>` overrides the provider default for that profile. A reached limit with a future reset records a profile cooldown. `/profile` labels the cooling row with the reset, refuses it, and opens on the next configured profile. A new thread advances the global choice past a cooling profile. A later snapshot can extend a cooldown but cannot shorten it; when a provider reports room for every reached window and a window's reset has moved at least ten minutes past the stored deadline, a newer snapshot clears the cooldown because the window reset early. A switch applies to the next turn and is refused while work runs; it invalidates the current thread's native session so the next turn starts fresh, and native resume, fork, and rewind refuse a session from another profile. A Codex entry or profile can also set `codexProfile` to a native profile name from `$CODEX_HOME/<name>.config.toml`; Baton converts that file's allowlisted settings (`model`, `model_provider`, reasoning effort, context window, catalog, features, and similar) into `codex app-server -c` flags on every spawn, resume, and orchestrated coordinator launch, because `codex app-server` rejects `--profile`. Switching or editing the binding invalidates the thread's native Codex session on the next turn (a fresh thread with a handoff preview), ignores cooldowns, sign-outs, and rate-limit snapshots recorded under the old binding, and refreshes the model catalog cache; the `codex profile` field is editable only for Codex.

### 13.6 Terminal capabilities

Baton sizes the interface from the terminal and redraws when it resizes. When the terminal regains focus, it clears the viewport and repaints the full frame, so content the terminal dropped while another window was active is restored. At startup Baton asks the terminal for its background color and picks a light or dark palette to match, so text, borders, selections, and diff tints stay readable on either; a focus gain or a return from an external editor asks again after a short idle pause, so a theme switch made while Baton runs is picked up without a restart. The theme row in `/settings` forces auto, light, or dark. It uses RGB colors only when `COLORTERM` is `truecolor` or `24bit`, or when `TERM` contains `direct`. A term that advertises `256color` without `direct` gets the nearest xterm-256 color, and every other term gets a 16-color palette picked by role, so the accent stays yellow and errors stay red instead of everything collapsing into gray. Set `NO_COLOR` to any non-empty value, or run with `TERM=dumb`, to draw without palette colors; selections and the composer caret switch to reverse video so they stay visible, and bold and underline still work. The interface needs an interactive terminal: when stdin or stdout is not one, Baton exits with a message and points to `baton exec` for scripts and pipes.

## 14. Safety and recovery

### 14.1 Approvals and permissions

Approval prompts are scoped to the thread that requested them. Answer with `y` to allow once, `a` to allow for the session, or `n` to deny. Provider choices also appear as rows that accept Enter.

### 14.2 Interrupted turns

When the TUI restarts in a directory and the newest thread's last turn was interrupted by an owner that no longer exists, Baton reopens that thread and resubmits the stored prompt once. The attempt is recorded in the store, so a crash loop cannot repeat it; a later restart marks the turn unverified and waits for an explicit `/retry`.

### 14.3 Processes

Each provider child has a recorded owner, PID, command line, and start time. Baton reaps a child left by a killed process only when all of those still match. A watchdog terminates the child within about two seconds when Baton disappears.

### 14.4 Worktrees

`baton worktrees` lists managed worktrees and task folders. `/worktrees` opens the same list in the TUI as a picker immediately; the list loads in the background with a `loading` header and then shows the branch, dirty or merged state, shipped marker, and path for each entry. The picker shows only the worktrees and task folders that belong to the current project, matched by each source repository identity root; `p` toggles between that project and every project, and a task folder belongs to every project it checks out. Enter starts a new unsaved thread in the selected worktree; the draft becomes durable on the first send. `s` switches the current thread into the selected worktree when the thread has no turns; `c` removes the selected worktree only when it is clean and merged or shipped, refuses the worktree the current thread is using, and names the reason when it skips. `baton worktrees --clean` removes clean worktrees whose branch is merged or recorded as shipped with a pull request. A clean detached worktree can be cleaned without `--force`: cleanup parks any commit that no ref holds on a new branch before removing the checkout. Before removal it runs the trusted `worktree.teardown` commands in that checkout, or in every checkout of a task folder; a failed teardown keeps the worktree or folder and is reported as the skip reason. A missing source project folder keeps the entry with the reason so a moved project does not lose its worktrees. Dirty work, or a branch with no merged commit and no recorded pull request, needs `--force`.

An initialized submodule no longer forces every cleanup to stop. Baton checks each checked-out submodule for a paused Git operation and for modified, staged, or untracked files, and checks every submodule repository for commits that exist on no remote. A clean result lets cleanup use Git's forced worktree removal without asking you to lose the submodule checkout, for a managed worktree or a task-folder checkout. A paused submodule operation, a missing or unreadable submodule, a symbolic link, a non-empty uninitialized submodule path, a dirty submodule, or any unpushed submodule commit keeps the worktree or task folder and names the reason. Paused-operation and paused-submodule checks run again after the trusted teardown, before removal, so a teardown hook cannot open the gap it just closed.

Cleanup reads parent and submodule status with full stat checks, forces untracked files into the dirty check and an unforced `git worktree remove`, and compares every tracked path behind `assume-unchanged` or `skip-worktree` against the index (content, executable bit, and symlink text, with a bounded scan that fails closed) before teardown and again before removal, so a checkout configured with `status.showUntrackedFiles=no`, `core.checkStat=minimal`, or `core.trustctime=false` cannot silently lose a new file, a same-size edit, or a hidden tracked edit in the checkout or an initialized submodule. `--force` still discards dirty work on request, an unforced removal refusal reports `worktree cleanup refused: <reason>`, and the TUI reports a hidden worktree as `dirty`. Cleanup re-reads HEAD right before removal: a detached checkout parks a commit that no ref holds on a new `detached-<folder>-<sha7>` branch, taking the first free `-2`, `-3`, and so on suffix without moving an existing branch, creates no branch when a durable ref already holds the commit, still parks the commit when the reachability walk fails on a broken ref, re-reads after the trusted teardown so a commit the hook made is parked too, and keeps the checkout with `worktree cleanup refused: <reason>` when the branch cannot be created.

Add `--ssh <host>` to list, clean, or create on a remote host: the command runs through the remote Baton and the remote store, and the local process opens no store. The repository paths and the working directory are paths on the remote host.

`baton worktrees create <title> --repo <path>...` creates one task folder with one checkout per repository, all on one branch. The checkouts live under `$BATON_HOME/worktrees/<short-run>/<task-slug>/<repo-name>`. Every source repository must be clean, and the branch must not already exist in any of them. A repository path Git cannot read is left out of the plan and reported in `skipped` with its reason; a plan with no readable repository fails without creating a folder. A failure rolls back the checkouts and branches that call created; an interrupted folder keeps a `creating` marker so `baton worktrees --clean --force` can finish the removal. `/worktree <title> --repo <path> --repo <path>` creates the same folder and switches the thread into it, with the folder as the working directory. Each source repository's trusted `baton.json` setup runs in its own checkout, in marker order; a failed setup or an unreadable trust decision stops the sequence, and `baton worktrees create --json` reports one `setup` row per repository. `baton worktrees ship <folder>` commits every checkout with changes and pushes the task branch to `origin` in every checkout, stopping at the first failure and reporting the rest as not run. `baton worktrees ship --json` reports one row per checkout. `baton worktrees pr <folder>` opens one pull request for every checkout that is pushed and ahead of its remote base, skips a checkout with an existing PR or nothing to open, stops at the first failure, and reports one row per checkout in `--json`.

### 14.5 Privacy

Baton sends no telemetry and has no hosted service. Prompts go to the harness you chose. Baton reads API keys from the OS keychain, `~/.baton/config.json`, the environment, or Claude and Codex settings. In API mode, it passes the key to the harness process. The MCP server reads the same local database and honors `BATON_HOME`.

## 15. Troubleshooting

### 15.1 doctor

`baton doctor` is the first stop. It lists each harness binary, its effective model, active profile, and auth, the config files, database size, thread count, tracked processes, the heaviest tracked agents by resident memory and CPU percent, host memory and disk availability with elevated or severe warnings that say how long a severe level has held, the one-minute load per CPU with how long it has stayed at or above one runnable thread per CPU, and a next action.

### 15.2 Common problems

| Symptom | What to try |
|---|---|
| `no harness` or a missing binary | Install the harness CLI and put it on `PATH` |
| A command is missing or `/auth` looks different | Run `baton --version`; it names the version and the build commit. `command -v baton` names the install that runs; upgrade that one |
| `schema_too_new: store schema ...` | The store was written by a newer Baton. Run `command -v baton` to name the binary, then upgrade that install with `brew upgrade billy-enrizky/baton/baton` or the curl installer |
| `/auth` says `missing <VARIABLE>` | Run `/auth <provider> api` and pick a source; the direct key form stores the key in `config.json`. Set the variable instead if you prefer the environment |
| `/auth` says `cannot read config` | Fix `~/.baton/config.json`; the picker did not overwrite it |
| A turn fails immediately | Run `baton doctor` and read the harness error |
| A worktree cannot be removed | It is dirty, or its branch has no merged commit and no recorded pull request; use `--force` only after checking |
| `gh` is missing | Install GitHub CLI and run `gh auth login` |
| A source checkout is dirty | Commit, stash, or accept the snapshot prompt |
| No pull request is found | Push the branch and open a PR first |

### 15.3 Getting more detail

- `/status` for the current thread.
- `/activity` for turn and tool history.
- `baton doctor --json` for a machine-readable diagnosis.
- `/agents` for subagent calls.
- `/commands` for every tool call in the thread.

## 16. Development and verification

### 16.1 Build and test

```sh
cargo build --locked
cargo test --locked
```

### 16.2 Verification

The repository keeps the CI contract in `docs/`, installed-binary probes under `.agents/`, and formal state models under `ci/formal/`. See [docs/ci.md](docs/ci.md) for the CI design and [docs/ci-acceptance.md](docs/ci-acceptance.md) for the measured feedback windows.

### 16.3 User guides

- [Install Baton](install.md)
- [Set up Baton](setup.md)

## 17. License

MIT. See [NOTICE](NOTICE) for third-party license terms.
