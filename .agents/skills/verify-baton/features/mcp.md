# MCP stdio server

## Sub-features
- Newline-delimited JSON-RPC 2.0 over stdio (`baton mcp`)
- `initialize` echoes the requested protocol version and names `baton`
- `tools/list` exposes 20 tools
- Read-only tools: status, wait, threads, turns, agents, activity, queue, messages, search, latest diff, doctor, processes, memories, orchestration runs, orchestration wait, and orchestration report
- `baton_messages` reads a thread's durable stored history, including the summary pair left by a stored compaction: the newest page by default (oldest-first within the page), `before=<message id>` for an older page, and `has_more` plus `next_before` for the next cursor. The live reply is only on the newest page. The tool description and the read-only and full initialize instructions tell agents to page stored history there instead of parsing provider transcript files
- `baton_status`, `baton_threads`, and the status carried by `baton_wait` include `last_error_class` and `usage_limit_reset_at`. A failed latest turn carries one of `usage_limit`, `provider_error`, `transport_error`, `permission_error`, `validation_error`, or `unknown`; only a usage-limit turn can carry an RFC 3339 UTC millisecond reset, the provider error reset wins over a cooldown, and the fallback is the cooldown of the thread's pinned profile or active profile. A non-failed turn (open, completed, or absent) returns null for both fields, and a non-usage failure carries no reset.
- A missing thread returns `Thread <id> was not found.` `baton_wait` is synchronous polling inside the call, never registers a background wake, returns no `next` or `wake` field, and its description says a timed-out wait must be retried after a restart
- `baton_orchestration_wait` blocks up to its `timeout_seconds` (positive, default 60, capped at 600) until a run leaves running status, returns `settled`, `timed_out`, `waited_ms`, the status, and the settled report; an id with no row yet is pending, so the wait reports `status: starting` and `timed_out: true` at expiry instead of failing; it is read-only and stays available on a read-only server; over HTTP it runs on a worker thread with a read-only store handle, so the shared server lock stays free and other tools keep answering; the HTTP path cancels its worker when the server stops and caps 16 concurrent waits, while stdio keeps one blocking call
- The call blocks the stdio loop, so other tools wait until it returns or times out
- `baton_orchestration_start` starts one durable orchestration run over stdio, requires `confirm: true`, uses the role registry, ignores provider, model, and effort fields, applies the MCP server permission mode, writes an `orchestration.start_request` row whose digest includes that mode, and returns the settled report or a timeout cancellation; `async: true` returns the run id and `status: starting` after the audit, with a detached `baton orchestrate --run-id` process running it after the server exits; a daily accepted-start budget from `mcp.maxStartsPerDay` or `--max-starts-per-day` (1 to 1000; config 0 or missing means no limit) refuses later starts after the cap
- `baton_fork` creates a new thread or attaches a native Codex/OpenCode session
- `baton_queue` can clear the queue explicitly; `baton_send` queues a follow-up with a `queue.add` audit row, and the follow-up waits until the current turn ends or the next turn starts
- The mutating tools are fork, send, queue clear, orchestration start, and orchestration settle; every other tool reads state
- A synchronous start blocks other stdio tools until it returns; an async start returns immediately and the run continues in its own process; `timeout_seconds` bounds only the synchronous wait. A retry starts a distinct run because there is no idempotency key; the plan-file check does not defend against a concurrent local writer that swaps the file after validation
- `--read-only` hides `baton_fork`, `baton_send`, `baton_orchestration_settle`, and `baton_orchestration_start`, and refuses queue clearing; queue listing and every other read tool stay available
- HTTP hides `baton_orchestration_start`; `baton_orchestration_wait` is available and runs outside the server lock
- HTTP tokens accept repeatable `--scope read|operate|admin`; `--scope` requires `--http`, the highest scope wins, no scope means all, and `--read-only` conflicts with `--scope`. Read keeps read tools, operate adds fork and send, and admin adds queue clear and every HTTP-available mutating tool; `baton_queue` stays visible to read, with clear refused at call time. Repeatable `--allow-project <path>` requires `--http` and restricts send, fork, and queue clear to threads under those canonical roots, refusing outsiders with `not_permitted`
- Repeatable `--allow-tool` exposes only the named tools and refuses every other name with `-32003`
- `--tls-cert` and `--tls-key` serve HTTPS; the key must be mode 0600, and TLS conflicts with `--trusted-overlay`
- An HTTP `initialize` returns an `Mcp-Session-Id`; later POSTs must send it, and `DELETE /mcp` ends it
- A POST response is framed as one `event: message` SSE frame when the client's `Accept` header includes `text/event-stream`; JSON stays the default, and a notification keeps its empty 202
- A missing session id is 400, an unknown or ended id is 404, and at most 1,024 sessions stay live
- A session expires after 30 minutes without a request; activity refreshes it, and expired sessions no longer block capacity
- On Unix, SIGHUP reloads the token file; a valid replacement takes effect and an invalid one keeps the current token
- Unknown tools return a tool result with `isError: true` and `unknown baton tool <name>`
- `/mcp` reads and writes `~/.baton/mcp.json`; a stdio entry carries `command`, `args`, `env`, and `enabled`, and a remote entry carries `url`, `headers`, and `enabled`
- `/mcp sync` expands `${NAME}`, `${NAME:-default}`, and `${env:NAME}` in command, args, env, url, and header values, skips disabled or incomplete servers, and names them in the notice
- `/mcp add <name> --url <url> [--header Name=value]...` adds a remote HTTP server; `/mcp add <name> <command> [args...]` keeps the stdio form, and the completions offer both flags
- Claude receives a remote server as `type: http` with `url` and `headers`; Codex receives `url` and `http_headers`; Cursor receives `url` with `headers` in `~/.cursor/mcp.json`; Grok receives `url` and `headers` in `~/.grok/config.toml`; Antigravity receives `url` with `headers` in `~/.gemini/config/mcp_config.json`; OpenCode writes every server under `mcp.servers`, with a remote entry as `type: remote` and a stdio entry as `type: local` with `command` as an argv array and `environment`
- With `CLAUDE_CONFIG_DIR` set, the Claude state file is `$CLAUDE_CONFIG_DIR/.claude.json`; otherwise it is `~/.claude.json`
- MCP server names start with a lowercase ASCII letter and use at most 48 lowercase letters, digits, `-`, and `_`
- `/mcp toggle <name>` and the picker flip an entry between enabled and disabled and save the registry

## Local adoption

On TUI startup Baton reads the MCP tables from `~/.codex/config.toml`,
`~/.claude.json`, `~/.gemini/config/mcp_config.json`,
`~/.gemini/settings.json`, `~/.cursor/mcp.json`,
`~/.config/opencode/opencode.json`, and `~/.grok/config.toml`. A name Baton
does not already own is added to `~/.baton/mcp.json`; an existing Baton entry
always wins. A Codex `bearer_token_env_var` becomes
`Authorization: Bearer ${NAME}`, and an `env_http_headers` value becomes
`${NAME}`. Grok stdio entries use `command`, `args`, and `env`, and its remote
entries use `url` and `headers`. A malformed, symlinked, or
oversized file is ignored so one harness cannot block the others. The first
adoption reports `imported N MCP servers from local harnesses`. A background
refresh repeats the adoption on every TUI launch, and `/import` runs it again
with the session, skill, and settings pass; an entry Baton already owns always
wins.

```sh
cargo test --locked --lib adopting_mcp_servers_reads_every_local_harness_shape
cargo test --locked --lib an_existing_baton_server_wins_over_a_harness_copy
cargo test --locked --lib an_unsafe_harness_name_is_skipped_and_the_safe_one_is_adopted
cargo test --locked --lib a_second_adoption_adds_nothing_and_a_malformed_file_does_not_block_others
cargo test --locked --lib adopting_with_no_harness_files_writes_no_registry
```

## How to get to it (user POV)
Point an MCP client at `baton mcp`. The server's working directory decides the
default thread for tools that omit `thread`.

## Registry sync

`/mcp` manages the servers Baton copies into Antigravity, Claude, Codex, Cursor, Grok, and OpenCode configs.
The registry is `~/.baton/mcp.json`. A server sets exactly one transport:

- stdio: `command`, optional `args` and `env`
- remote: `url`, optional `headers`

Every entry accepts `enabled`, which defaults to true. Values expand `${NAME}`,
`${NAME:-default}`, and `${env:NAME}`. A missing variable, an empty command or
url after expansion, both transports at once, `args` or `env` on a remote
entry, `headers` on a stdio entry, a url without `http://` or `https://`, an
invalid header name, an unsafe name, or a disabled server is skipped and named
in the `/mcp sync` report. Keep keys in the environment and reference them
here; sync writes the expanded value into the harness config, so that config
holds the key. A skipped entry that is not disabled keeps the harness entry
the previous sync wrote. A malformed registry is an error, and `/mcp add`,
`remove`, `list`, and `sync` refuse to overwrite it. A save is atomic and
writes the file with mode 0600 on Unix.

Harness projections:

| Harness | stdio | remote |
|---|---|---|
| Claude | `command`, `args`, `env` | `type: http`, `url`, `headers` |
| Codex | `command`, `args`, `env` | `url`, `http_headers` |
| Cursor (`~/.cursor/mcp.json`) | `command`, `args`, `env` | `url`, `headers` |
| Grok (`~/.grok/config.toml`) | `command`, `args`, `env` | `url`, `headers` |
| Antigravity (`~/.gemini/config/mcp_config.json`) | `command`, `args`, `env` | `url`, `headers` |
| OpenCode (under `mcp.servers`) | `type: local`, `command` argv array, `environment` | `type: remote`, `url`, `headers` |

The Claude state file is `$CLAUDE_CONFIG_DIR/.claude.json` when that variable
is set, and `~/.claude.json` otherwise. Cursor and Grok read their homes from
`CURSOR_HOME` and `GROK_HOME`, falling back to `~/.cursor` and `~/.grok`.
Antigravity reads `GEMINI_HOME`, falling back to `~/.gemini`; its config is the
same file Baton adopts from and links into the isolated Antigravity profile.
OpenCode keeps `mcp.timeout` and any skipped entry's existing shape. A Codex or
Grok update edits the existing `mcp_servers.<name>` table, so a second sync
does not append a duplicate section.

The unit tests are:

```sh
cargo test --locked --lib sync::tests::mcp_registry_expands_environment_references_in_every_field
cargo test --locked --lib sync::tests::mcp_registry_skips_disabled_missing_and_unsafe_servers
cargo test --locked --lib sync::tests::mcp_registry_defaults_omitted_fields_and_round_trips_enabled
cargo test --locked --lib sync::tests::mcp_sync_json_carries_only_the_harness_fields
cargo test --locked --lib sync::tests::mcp_registry_requires_exactly_one_transport
cargo test --locked --lib sync::tests::mcp_registry_validates_remote_urls_and_header_names
cargo test --locked --lib sync::tests::mcp_sync_codex_writes_remote_url_and_headers
cargo test --locked --lib sync::tests::mcp_sync_opencode_writes_a_command_array_and_remote_entries
cargo test --locked --lib sync::tests::mcp_sync_cursor_writes_mcp_servers_and_preserves_other_state
cargo test --locked --lib sync::tests::mcp_sync_grok_writes_mcp_servers_and_preserves_other_config
cargo test --locked --lib sync::tests::mcp_sync_antigravity_writes_mcp_servers_and_preserves_other_state
cargo test --locked --lib sync::tests::mcp_sync_harness_paths_cover_every_supported_harness
cargo test --locked --lib sync::tests::claude_state_path_follows_the_config_directory
cargo test --locked --lib sync::tests::mcp_registry_refuses_malformed_json_instead_of_loading_an_empty_registry
cargo test --locked --lib sync::tests::mcp_registry_is_saved_with_private_permissions
cargo test --locked --lib mcp_list_names_disabled_and_incomplete_servers
cargo test --locked --lib mcp_toggle_flips_enabled_and_persists
cargo test --locked --lib mcp_toggle_picker_flips_the_selected_server
cargo test --locked --lib mcp_add_records_a_remote_url_and_headers
cargo test --locked --lib mcp_add_refuses_ambiguous_or_invalid_servers
cargo test --locked --lib mcp_add_completion_offers_a_remote_url_and_header
```

The TUI test writes a registry with one disabled server and one missing
variable, checks both are named by `/mcp list`, and checks an unsafe name is
refused by `/mcp add`. It then writes malformed JSON and proves `/mcp add`
refuses to overwrite it. The sync JSON test proves `enabled` never reaches a
harness config. The store tests prove malformed JSON is an error and a saved
registry is mode 0600.

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/mcp_probe.py \
  --binary ~/.cargo/bin/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe creates one empty thread with `baton new`, starts `baton mcp` in the
same throwaway cwd, and sends `initialize`, `tools/list`, `baton_status`,
`baton_turns`, `baton_threads`, `baton_agents`, `baton_doctor`, one orchestration
wait on a missing run, and one unknown tool. It needs no provider turn or external account. It passes only when the
protocol version echoes, all 20 tools are present, the status, turn, and agent
counts match the seeded thread, doctor has a next action, the unknown tool is an
error, stderr is empty, and the server exits 0. The probe also requires a
missing-run wait to time out as `starting`. The read-only run lists 16 tools,
hides start and settle, refuses both, and still serves queue listing. The HTTP
probes list 19 tools because start is stdio-only, and the token-reload probe
asserts that start is absent.

The thread read probe seeds a five-message thread with a live reply and a
second thread holding a stored compaction's summary pair, then pages both over
a read-only stdio server:

```sh
.agents/skills/verify-baton/scripts/thread_read_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

`thread_read_probe.py` creates two threads with `baton new`, inserts five rows
and a fresh live reply into one and the compacted summary pair plus two later
rows into the other, starts `baton mcp --read-only`, and calls `baton_messages`
with `limit: 2` and then `before` cursors. It proves the three pages return
every row once, `has_more` and `next_before` track the oldest returned id, live
appears only on the newest page, the stored-compaction transcript is readable,
a `before` of `0`, `-3`, or `"3"` is refused, omitting `thread` uses the newest
thread in the cwd, the JSON schema exposes `before`, and the description and
initialize instructions name paging and transcript files.

The thread status probe seeds failed, completed, and running turns and drives the real read-only server and CLI:

```sh
.agents/skills/verify-baton/scripts/mcp_thread_status_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

`mcp_thread_status_probe.py` creates six threads with `baton new`, pins some to the `work` profile, seeds profile cooldowns and turn rows, and starts `baton mcp --read-only`. It proves `baton_status` exposes the provider reset parsed from an error, the pinned and active profile cooldown fallbacks, and null fields for a transport failure and a completed turn; `baton_threads` carries the same failure class and reset for the pinned cooldown thread; `baton_wait` settles a completed thread with null failure fields and times out on a running thread without `next` or `wake`; the missing-thread error uses the exact wording; both tool descriptions name the relevant failure and polling terms; and `baton status --json` and text output carry the same fields while the text form hides them on a completed turn. The related unit tests are `mcp::tests::status_reports_a_failure_class_and_usage_limit_reset`, `status::tests::failure_fields_classifies_and_resolves_a_usage_limit_reset`, `profile_cooldown::tests::thread_cooldown_follows_the_pinned_profile`, `profile_cooldown::tests::a_configured_agent_thread_has_no_builtin_provider_cooldown`, `provider_failure::tests::classifies_each_structured_failure_kind`, `provider_failure::tests::usage_limit_reset_parses_provider_forms`, `provider_failure::tests::usage_limit_reset_at_keeps_millisecond_precision`, `provider_failure::tests::a_standalone_429_is_the_only_status_code_signal`, and `mcp::tests::resolve_thread_rejects_an_ambiguous_prefix`.

The focused start probe spends one small Codex API turn:

```sh
.agents/skills/verify-baton/scripts/mcp_orchestration_start_probe.py \
  --binary target/debug/baton --require-live \
  --evidence-dir local_docs/verification/evidence
```

Add `--async` to start, stop the MCP server before waiting, and prove the
detached process settles the run through `baton runs wait`. The async formal
gate is `local_docs/verification/mcp-orchestration-async-state-machine`.

The sync probe seeds a stdio server and a remote server, drives `/mcp sync` in the real TUI in an isolated `HOME`, `CURSOR_HOME`, `GROK_HOME`, and `GEMINI_HOME`, asserts the Antigravity, Cursor, Grok, Claude, Codex, and OpenCode configs it wrote, and then asks the installed `agy`, Codex, Claude Code, Cursor, Grok, and OpenCode CLIs to read their own config. A missing CLI is reported as skipped:

```sh
.agents/skills/verify-baton/scripts/mcp_sync_probe.py --binary target/debug/baton
```

The scope probe starts plain HTTP servers with `--scope read` and `--scope operate`, checks the visible tool lists, and requires the refused call to name the missing scope:

```sh
.agents/skills/verify-baton/scripts/mcp_scope_probe.py --binary target/debug/baton
```

## Gotchas
- MCP stdio is one JSON object per line, not Content-Length framing.
- The SSE framing is one frame per response, then the connection closes. There is no long-lived stream, no server-initiated messages, and no `Last-Event-ID` resume.
- `tools/call` wraps the payload as pretty-printed JSON inside `content[0].text`.
  Parse that string before asserting fields.
- Run `baton mcp` with the project cwd. `baton_threads` without `all` filters by
  the server cwd.
- The probe seeds an empty thread, so it does not exercise provider turns; those
  are covered by the adapter tests and the slash probe.
- A read-only server returns JSON-RPC error `-32003` for a mutating tool. It does
  not write an audit row or change the queue.
- `mcp_https_probe.py` needs `openssl` and proves a real HTTPS handshake. It
  connects to `127.0.0.1` with the generated certificate as the root, then
  initializes, lists and calls tools with the returned session, and deletes it.
- `mcp_token_reload_probe.py` proves SIGHUP reload, old-token rejection, new-token
  acceptance, the invalid-file fallback, and a live session on each accepted
  token on a real HTTP process.
- The `mcp.json` registry is separate from `baton mcp`. Changing it does not change the tools Baton serves or the HTTP auth rules.
- A missing environment reference skips the whole server. It does not sync a partial command or an empty key.
