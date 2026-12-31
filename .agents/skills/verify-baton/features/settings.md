# Settings

## Sub-features
- Global default session mode: `orchestrate` or `single`, persisted in `config.json` and applied to new sessions and `/new`.
- Global send shortcut: `enter`, `ctrl-enter`, `shift-enter`, or `ctrl-enter-multiline`, persisted as `sendShortcut` and applied to the live composer; `send_shortcut.md` owns its journey.
- Global terminal bell: `off` or `on`, persisted in `config.json` and applied to the current TUI immediately.
- Global schedule missed-run policy: `coalesce` or `skip`, persisted as `schedule.missedRun` and read by the next host scan.
- Global delete old tool calls: `off` or `on`, persisted as `deleteOldToolCalls` and read by the `baton serve` retention pass; the row shows `labs; runs over 1 GiB` and turning it on warns that idle tool calls and reasoning are deleted only when the database is over 1 GiB and that messages and answers stay.
- Global Vim composer mode: `off` or `on`, persisted as `vimMode` and applied to the live composer immediately; the row hint is `esc enters normal; i or a inserts`, turning it on says `vim composer mode on; esc enters normal, i or a inserts`, and turning it off says `vim composer mode off; the composer types directly`; `vim.md` owns its journey.
- Available harness settings: permission, approval, sandbox, and key-name values shown read-only. The row does not claim to mirror every provider-owned current value.
- The selected category's full option list, with the pending value marked.
- A machine policy can manage `defaultMode`, `notificationsBell`, `scheduleMissedRun`, `autoMemory`, and `deleteOldToolCalls`. A `locked: true` row shows the value plus `locked by <organization>`, Enter refuses the change and names the value, and new sessions, the live bell, the host schedule scan, Claude auto-memory, and step retention use the locked value. A `locked: false` entry supplies a default; `/settings` shows it without a lock, and a user write then wins.
- A machine policy can allow only named built-in providers with `limits.allowedProviders`. `/switch` and `/multi` mark a denied row `policy denies` and refuse it, the planner sees only allowed providers, and every turn path, including exec, attach, MCP send, and orchestration workers, refuses a denied thread before the harness starts. Configured ACP agents are denied under an allowlist unless `limits.allowConfiguredAgents` is true.
- A machine policy can disable the remote surfaces with `limits.allowRemote: false`. `serve`, `attach`, grants, MCP HTTP, detached host start, and every `--ssh` command are refused before they open a socket, start a process, or connect; the local TUI and local CLI stay available.
- A machine policy can disable `baton update` with `limits.updates.mode: "off"`. `"auto"` or an absent mode leaves the updater available. `limits.updates.feedUrl` points at a manifest with one archive for the current target; `baton update` validates HTTPS, verifies the archive SHA-256, checks the replacement's `--version`, refuses a manifest older than the running version, and then replaces the Unix executable. Without a feed, Homebrew or Cargo keeps handling the update. Windows custom-feed self-update is not supported.

## Problem statement

The old `/settings` picker showed harness values as if Enter applied them, but Enter only printed a notice. It also did not expose the two preferences Baton owns: the default session mode and the terminal bell.

## Goals and non-goals

Goals: make Baton-owned preferences writable, show their current value, list the selected category's complete choices, update the live bell, apply the schedule policy on the next host scan, make old tool-call retention opt-in under the 1 GiB gate, preserve unrelated config keys, and refuse to overwrite a malformed config.

Non-goals: writing harness-owned configuration from a generic picker, editing keymap or managed policy files, and profile management. Concurrent writers are serialized by the config lease on Unix and Windows.

## Approach

The picker has global rows first and read-only harness rows after them. A global row applies to Baton's `config.json`; a harness row only reports an available option list. `write_global_setting` calls `config::update_config_file`, which takes the per-home `config.lock` lease, loads, changes one field, saves, and releases. A strict load distinguishes a missing file from a malformed one, so a bad file cannot become an empty config. Unknown nested fields survive a save. The write goes to a mode-0600 temporary file, syncs, renames over `config.json`, and syncs the directory; a new Baton home is mode 0700.

## Alternatives considered

- A separate `baton config` command for globals was rejected for this slice because it separates the setting from the live TUI state and needs a second discoverable surface.
- Writing every harness row in place was rejected because each adapter has its own file format, precedence, and preservation rules. A generic writer can corrupt provider-owned configuration.
- A single global config that replaces the harness picker was rejected because terminal users still need to inspect which values the current harness understands.

## Risks and mitigations

- A concurrent external writer can race the save. Every settings, auth, profile, keymap, and CLI write takes the per-home `config.lock` lease across the load, change, and save, so the second writer waits and then applies to the first writer's file. A lease that stays busy for five seconds reports `config_lock_busy`. Unix uses `flock`; Windows uses an exclusive open; any other platform keeps the atomic replace without a lease.
- Harness rows can look more authoritative than they are. They are labelled read-only, and this guide does not call them current provider state.
- The bell rings on turn end, an approval request, and a provider question; a two-second limiter mutes a burst.
- A malformed config blocks the write and leaves the file untouched, with an error notice. Unknown top-level types that cannot satisfy the typed schema also fail closed.
- Step retention is permanent: turning `delete old tool calls` off stops future deletion but cannot restore rows already deleted. It runs only in `baton serve`, only when live size is at least 1 GiB, and checks the setting again before every 50-row batch.

## How to get to it (user POV)
Start `baton` and type `/settings`. Up and Down select a category. Left and Right, Tab, or BackTab select a value. Enter writes a global value and keeps the picker open. Enter on a harness row reports that the row is read-only. Escape closes the picker.

## Driving it with the PTY harness
```sh
.agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The slash probe opens `/settings`, requires the global and Claude rows, the selected category's marked option list, `enter apply`, and `esc`; `send_shortcut_probe.py` drives the `send shortcut` row through a real apply. It selects `single`, applies it, requires the new-session notice, checks the bell's option list, turns it on, requires the bell notice, opens a harness category to check its read-only option list, and checks the persisted `config.json`.

`policy_settings_probe.py` starts the real TUI with a policy that locks the original three settings, checks the startup count, every `locked by Example Corp` row, the refusal notice, and `/status` reporting `session: single` on a new thread.

`tool_call_retention_probe.py` drives the real TUI to open the `delete old tool calls` row, check its `labs; runs over 1 GiB` hint and `[off], on` choices, turn it on and off with the config and audit writes, and start under a policy that locks it. It then starts the real `baton serve` against a seeded 1.2 GB SQLite store and checks that old and delegated idle threads shed tool and reasoning rows while fresh, side-chat, live-turn, queued-task, and inside-two-day delegated threads keep them, a stale running turn is settled first, deleted pages are reclaimed, the stamp holds the interval, the default is off, and the 1 GiB gate records the stamp without deleting. Evidence: `tool-call-retention-1798637653-85376` (28/28).

`policy_default_probe.py` starts the real TUI with the same three values unlocked, checks the rows have no lock marker, creates a thread on `single`, changes the default to `orchestrate`, and creates a second thread on `orchestrate`.

`policy_provider_probe.py` starts the real TUI with an allowlist for Codex only, checks the denied Claude row in `/switch`, confirms the refused selection keeps the picker open with the policy reason, then opens `/multi`, refuses Claude with Space, and selects Codex.

`policy_remote_probe.py` serves a signed remote policy from a local HTTP server and drives the real binary: `baton policy sign` makes the token and refuses a pointer, `baton policy check` resolves the pointer as a draft without writing `BATON_HOME/managed-policy.jwt`, `baton policy show` downloads, verifies, and saves it, wrong key, wrong audience, redirect, and HTML answers are refused, a saved token keeps the policy applied when the URL goes down, a poisoned saved copy refuses a required pointer and leaves an optional one unrestricted, and the TUI starts under the downloaded cap and refuses to start without a usable policy.

## Gotchas
- The default session mode applies to new sessions and `/new`. It does not rewrite the current thread. `/fork` keeps the source mode and `/worktree` starts a single-harness thread.
- Harness rows are intentionally read-only until each harness has a writer that preserves that harness's own configuration. Their value column is a set of available choices, not the provider's live state.
- The bell changes the current TUI immediately. It rings on turn end, an approval request, and a provider question, with a two-second limiter.
- A malformed existing config refuses the write and stays byte-for-byte unchanged. Fix the JSON, then reopen `/settings`.
- Two Baton processes can write settings at the same time. On Unix and Windows the second waits for `config.lock` (up to five seconds), then loads the first writer's file, so both changes survive. The Rust test `concurrent_config_updates_keep_both_changes` proves it with two threads, the settings picker test proves the TUI path, and `config_lease_probe.py` is a real-binary smoke test with two CLI writers. On a platform with no lease, only the atomic replace remains.
- The read-only row itself does not show a live provider value. The options line shows the available choices with the cursor, and the notice calls the result an option, not the harness's current setting.
- A locked setting is enforced even when `config.json` says otherwise. `locked: false` is refused by this policy version, so an administrator cannot mistake a default for a lock.
- Baton has no separate Labs screen. The `/settings` row's `labs; runs over 1 GiB` hint and the warning notice on turning it on are the TUI equivalent of T3's Labs warning.
- Old tool-call retention starts in `baton serve`, not in the TUI process. Turning it on in `/settings` writes config, but rows are deleted only after the host starts a due pass.
