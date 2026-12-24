# Baton Chrome Extension

MV3 browser surface for the local Baton runtime. This package is the extension only. It does not contain a harness runtime, a model catalog, or durable agent state. Those stay in the Baton host.

## Toolchain

- Bun (one lockfile: `bun.lock`)
- Vite
- TypeScript
- oxlint
- React

Do not add npm, yarn, or pnpm.

## Commands

```sh
bun install
bun run build     # Vite UI build, then service-worker build
bun run test      # manifest and built-output checks
bun run lint
bun run typecheck
bun run e2e       # build, pack, and drive the extension in headless Chrome
```

The first e2e run may need `bunx playwright install chromium`.

Icons live in `public/icons` and are generated from `icon.svg` at 16, 32, 48, and 128 px. The manifest declares them for the extension and the toolbar action. See `local_docs/Web Store Checklist.md` for the permission review, privacy posture, and publish steps.

`bun run e2e` unpacks `baton-extension.zip` into a clean profile, loads it into headless Chrome for Testing through Playwright's `chromium` channel, triggers the toolbar action through the Chrome DevTools `Extensions.triggerAction` command, and verifies the workspace opens with no console errors. It also enforces startup, first streamed output, PTY latency, tab snapshot, and JS heap budgets. It runs headless so it does not take over the screen.

Set `BATON_HEADFUL=1` to run headful and `BATON_CHROME_EXECUTABLE=/path/to/chrome` to use a system Chrome for Testing binary. The result includes the browser user agent so a headful run can be distinguished from a headless one. Set `BATON_E2E_AUTOSTART=1` to skip the test-managed server and prove the native host starts `baton serve` on first use; the test stops that server through its host claim. A Daytona Linux run with Xvfb, Openbox, Chrome for Testing 161, and the real native host is recorded in `local_docs/Daytona Thin Slice Verification.md`.

The e2e context uses an explicit 1280x900 viewport so headful and headless runs exercise the same responsive layout. Set `BATON_E2E_SCREENSHOT=/path/thread.png`, `BATON_E2E_RICH_SCREENSHOT=/path/rich.png`, `BATON_E2E_APPROVAL_SCREENSHOT=/path/approval.png`, `BATON_E2E_SKILLS_SCREENSHOT=/path/skills.png`, `BATON_E2E_MCP_SYNC_CONFIRM_SCREENSHOT=/path/mcp-sync-confirm.png`, `BATON_E2E_MCP_SYNC_SCREENSHOT=/path/mcp-sync.png`, `BATON_E2E_SKILL_PUBLISH_SCREENSHOT=/path/skill-publish.png`, or `BATON_E2E_AUTOMATIONS_SCREENSHOT=/path/automations.png` to capture the running thread, rich Markdown thread, approval stack, Skills and MCP page, MCP sync confirmation, MCP sync result, skill publish result, and Automations page at 1448x1018 without changing persisted UI state. The latest headful Daytona receipt is recorded in `local_docs/T3 Thread Surface Redesign.md`.

## Load unpacked

1. `bun run build`
2. Open `chrome://extensions`.
3. Enable Developer mode.
4. Choose "Load unpacked" and select `extension/dist`.
5. Install the native host with the extension id shown on the card:
   `sh native/install.sh --extension-id <id>`
6. Click the Baton toolbar action.

No separate `baton serve` terminal is needed. The native host starts the local server on first use and leaves it running for later connections.

The first open shows a centered composer and a collapsed sidebar. Use `Open workspace` to reveal the harness, terminal, files, browser, and settings surfaces. Sending a prompt or opening a thread switches to the T3-style running-thread view: a 44px icon rail, a sidebar that collapses from its chevron, the header toggle, or Ctrl/Cmd+B, a project/thread breadcrumb, a centered transcript with right-aligned user bubbles, and a rounded bottom composer. The sidebar groups Active and Settled threads, keeps Pinned work separate, remembers its width, and persists collapse state. The thread view shows a changed-files summary when a diff exists and floating project and approval cards when the right panel is closed; below 1200px or with the right panel open those cards return to the reading column. A dockable right panel hosts Files, Changes, Worktrees, Usage, Activity, and Agents with tabs, keyboard resize, persisted width, and Ctrl+Alt+B or Cmd+Alt+B. The app rail switches between Threads, Activity, Changes, Files, Skills and MCP, Usage, Browser, OpenBrowser, and Settings, so only one workspace surface is shown at a time instead of one long page.

## Native host

The extension talks to `baton native-host` over Chrome native messaging. The host translates Chrome's length-prefixed frames to the Baton host socket and owns no state.

Install it with the extension id shown on `chrome://extensions`:

```sh
sh native/install.sh --extension-id <id>
```

The installer writes an executable wrapper under `~/.baton/native-host` and a `com.baton.host.json` manifest into the Chrome, Chrome for Testing, and Chromium native messaging directories. The wrapper captures the install-time `PATH` and harness home environment so the auto-started server can find the same CLIs. Pass `--baton-bin`, `--home`, `--install-dir`, or repeated `--browser-dir` options for custom setups. On Windows, run `native/install.ps1 -ExtensionId <id>`; it writes the wrapper and registers the manifest under HKCU.

When the extension first connects, `baton native-host` connects to the local server socket or starts `baton serve` and waits up to 15 seconds for it. The server outlives the native messaging connection, so turns and PTYs survive service worker suspension. Server output appends to `~/.baton/native-host/serve.log`. Set `BATON_NATIVE_HOST_NO_AUTOSTART=1` in the wrapper environment to keep the old connect-only behavior for supervised setups. The workspace allows 15 seconds for ordinary requests and 120 seconds for local import and OpenBrowser installs.

The workspace sends requests through the service worker, shows whether the local host is reachable, lists harnesses and models, saves an API key through the host, and streams a turn. The composer continues the open thread, queues follow-ups while a turn runs, removes or clears queued rows, and drains the next follow-up when the turn ends. Steer running turn delivers a new instruction to the active harness, a rejected steer falls back to the queue, and Interrupt stops the turn. A failed turn offers Retry, and Resume local session imports an unimported Codex, Claude, Cursor, Grok, Antigravity, or OpenCode session as a new thread. When the open thread has turns the current harness has not covered, Send opens a handoff preview with send-with-handoff, send-without-handoff, and cancel choices. Approval requests and harness questions appear in the floating right-side stack on wide screens or inline on narrow screens, with their choices, custom answers, and submit path. When the workspace is in the background, a new request also creates a Chrome notification that focuses the workspace when clicked. The Activity section lists subagents, orchestration runs with their tasks, and the host audit log. The Usage section shows per-turn token and cost totals for the open thread. The Worktrees section lists the project git worktrees and branches. Composer drafts persist per thread, Ctrl+F or Cmd+F filters the transcript, Alt+Left/Right cycles threads, Ctrl+Shift+1..9 jumps to a thread, and Pop out opens a second workspace window. The terminal has its own search with match counts and next/previous navigation, and Quick commands saves labeled PTY commands that run with one click. Settings persists theme, notification, default working directory, and agent launch defaults for harness, model, and effort. Accounts lists the host's Baton auth profiles for every built-in harness, shows cooling or signed-out state, switches the active profile through the host, and refreshes the harness catalog without exposing API key values. Theme settings can use system colors or a custom background and text pair. Project settings override launch defaults for new threads. Settings lists the keyboard shortcuts and has section navigation for General, Project, OpenBrowser, and Shortcuts. Threads can be pinned into a Pinned section, with running threads grouped under Active and finished work under Settled. Settings also persists an accent color and shows the current project. Per-project name, default model, and default effort persist in browser storage and apply to new threads in that project. Git settings reads and writes the project's local user.name, user.email, and init.defaultBranch through the host. Orchestration runs expand to their tasks, and subagents open a detail sheet. A workspace rail jumps to sections, the command palette switches threads, and a status bar shows host, thread, terminal, and queue state. The Workspaces rail item opens a project list with thread counts and applies the existing project filter. The sidebar also filters threads by project and has Activity, Usage, and Settings footer links. Its header has a Baton home link, a local-host environment pill, Back/Forward controls for thread history with Ctrl+[ / Ctrl+] or Cmd+[ / Cmd+], and a collapse chevron. The Changes section shows the latest diff message and checkpoints, with a per-checkpoint diff against the worktree. A dockable right panel hosts Files, Changes, Worktrees, Usage, Activity, and Agents with tabs, keyboard resize, persisted width, and Ctrl+Alt+B or Cmd+Alt+B. The Agents tab searches imported threads and local unimported sessions, opens or resumes them, and can open an imported session as a side-chat tab beside the current transcript. The Files section searches project files and contents through the host and previews a selected file. The Skills and MCP section (`Alt+I` or the rail) shows discovered skills, adopted MCP servers, per-harness config summaries, file issues, a search box, and a Rescan action backed by the same idempotent local import; it never returns secret values. Sync to harnesses writes the Baton MCP registry into the selected Claude Code, Codex, and OpenCode configs after an inline confirmation, keeps one .bak copy beside each changed config, records an mcp.sync audit row, and reports which configs changed or were already in sync. Each skill row has a Publish action that copies the skill directory into another harness global skills root after an inline confirmation, defaults to the other primary harness, leaves an existing copy untouched, records a skill.publish audit row, and reports the destination path. The Automations section (`Alt+O` or the rail) lists host schedules, creates a cron automation for a thread, pauses or resumes a schedule, and removes one with an inline confirmation; every mutation is audited host-side. The left thread sidebar searches and opens threads, toggles with Ctrl+B or Cmd+B, resizes with pointer or arrow keys, persists its width, and becomes an overlay below 800px. Ctrl+K or Cmd+K opens a command palette for thread, terminal, tab, and OpenBrowser actions. Typing at least two characters also searches the open project's file names and contents through the host, and selecting a result opens it in the Files dock. Typing `/` in the composer opens a keyboard-first suggestion menu for terminal, files, activity, changes, skills, automations, usage, settings, find, and a new thread; ArrowDown and ArrowUp move, Enter runs, and Escape clears it. On connect it automatically imports new local sessions and chat histories from Claude Code, Codex, Cursor, Grok, Antigravity, and OpenCode, adopts MCP servers from their environment-aware homes, and catalogs skills and settings. Local details lists imported sessions with an Open action, discovered skills, harness settings, and adopted MCP server names without exposing API key values. The optional OpenBrowser section detects the CLI, installs it on request, adds the MCP server to Claude, Codex, or OpenCode, installs the skills pack, verifies each result, and links to the repository without auto-starring. It reads tab metadata and page snapshots through revocable per-origin grants, marks every snapshot as untrusted, flags instruction-override, role-impersonation, tool-request, and secret-request signals, and runs tab actions with approval and undo. Long assistant and tool text starts collapsed at 480px and opens from a full-width Show more row; user prompts and the live stream stay open. Markdown prose renders inline code, bold, italics, and links; a pipe table becomes a real table with the header repeated per cell below 560px; a fenced code block is highlighted for Bash, Rust, JavaScript, TypeScript, Python, JSON, TOML, YAML, and diff. Message entry and live indicators follow Orca motion timings (240ms card entry, 1s spinner, 1.2s live dot) and stop under `prefers-reduced-motion`.

## Permissions

The extension requests `nativeMessaging`, `storage`, `tabs`, `scripting`, and `notifications`. Page reads use optional `http` and `https` host permissions granted per origin at runtime, session restore uses the optional `sessions` permission, and explicit tab grouping uses the optional `tabGroups` permission. `identity` for browser OAuth remains a future addition and must be justified in the capability matrix.
