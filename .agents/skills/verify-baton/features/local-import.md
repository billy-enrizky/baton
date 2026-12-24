# Import local harness state

## Sub-features
- `/import` first adopts MCP servers, reads skills, and reads model, auth, and permission settings from every local harness, then imports up to 50 recent unimported sessions from Claude Code, Codex, Cursor, Grok, Antigravity, and OpenCode. A session failure does not roll back an MCP server the pass already adopted.
- The completion notice names all four results in one comma-separated sentence, for example `imported 2 local sessions as threads, adopted 3 MCP servers, 14 skills available, 6 harnesses configured`. The session clause counts sessions that could not be read; it does not name them individually.
- An automatic refresh runs on every launch: it imports up to 10 unimported sessions, then refreshes MCP adoption, skills, and settings. The session scan skips every key already in `provider_sessions`, so an archived thread is never recreated.
- The scan is bounded per provider by the requested limit. Claude, Codex, and Cursor transcripts stream through the 4,000-record cap and an oversized file is rejected without reading the rest. Claude discovery excludes `subagents/agent-*.jsonl` before sorting and the parser also rejects those paths. A hint over at most 8 non-empty lines skips already-imported Claude and Codex files before parsing: a normal Claude file hints only when every non-skipped `sessionId` in the preview equals the file stem (the parser keeps the last non-skipped id for compatibility); Codex takes the first `session_meta` payload with a nonempty string `id`, else a nonempty string `session_id`, with no path comparison. A `TranscriptKind` selects the parser and hint instead of a path substring, so a Claude project directory containing `rollout-` still parses as Claude. The five file-backed providers stop once they have `limit.min(SESSION_SCAN_LIMIT)` unimported sessions; OpenCode keeps one 500-row query and post-filters imported rows. `baton import`, the picker, and the browser share `recent_sessions_with_imported`. Public `scan_*_sessions` callers keep the same newest-first, de-duplicated result.
- An automatic refresh stays quiet only when it imported no session, skipped none, adopted no MCP server, and found no MCP error. A skipped session or MCP error is reported even when nothing changed. A manual `/import` always reports every count, and an MCP adoption failure is reported as an error in the same notice.
- A read-only client skips the background write pass. The startup MCP adoption still runs.
- `LocalSources` carries the Claude, Codex, OpenCode, Cursor, Grok, and Gemini/Antigravity roots plus the extra skill roots and the MCP sources. MCP sources and the Cursor, Grok, Antigravity, and Gemini skill roots resolve the same environment-aware homes as sessions and settings, so a custom `BATON_HOME` does not hide a custom harness home. `discover_local_state` owns MCP, skills, and settings discovery; `scanner::import_recent_sessions` owns session import.
- The browser workspace runs the same import on connect. When the request omits `limit`, the socket command defaults to 50 (`local_import::DEFAULT_IMPORT_LIMIT`); an explicit limit is clamped to 500, and absent, negative, non-integer, string, null, or otherwise non-`u64` values fall back to 50. The CLI keeps its global `--limit` default of 50 and passes it through; each provider caps at 500, so a large CLI limit can return up to 3,000 sessions across six providers. The CLI summary is `imported N` or `imported N, skipped M`, where `skipped` counts selected sessions whose hydrate or export failed. Local details lists imported sessions with an Open action, then skills, harness settings, and adopted MCP server names. Opening a session loads its stored messages through the existing thread cursor.
- Reports never include an API key value. Settings report only whether a key is present.

## How to get to it (user POV)
Open Baton in a project and type `/import`. The composer shows the command, Enter starts the background pass, and the notice reports sessions, MCP servers, skills, and configured harnesses. Use `/sessions` or `/resume` to choose one session interactively.

## Driving it with verify-baton
```sh
cargo test --locked --lib local_import
cargo test --locked --lib a_local_import_event
cargo test --locked --lib an_automatic_local_import
cargo test --locked --lib import_command
cargo test --locked --lib harness_mcp_sources_follow
cargo test --locked --lib read_only_skill_root_maps
cargo test --locked --lib scanner
cargo test --locked --test import_cli
uv run --no-project python scripts/idle_cpu_probe.py \
  --binary target/debug/baton \
  --check scripts/idle-cpu-baseline.json --json
```

The first command covers `discovering_local_state_reports_each_source_without_a_session` and the secret-free report. The TUI tests cover the manual summary, the quiet automatic pass, the pending guard, and two launch passes where the first imports one session and the second imports none. The `scanner` suite covers the record cap with a counting reader that stops at the 4,001st non-empty line, an oversized transcript hiding the next valid session, Claude and Codex hint identity and mismatch fallback, subagent paths excluded from discovery and parsing (including 501 newer subagent files not hiding an older session), a Claude project path containing `rollout-`, candidate early stop and exact hint invocation counters, limit zero skipping provider discovery, imported sessions being skipped before reading for Claude, Codex, Cursor, Grok, and Antigravity, and OpenCode post-filtering an imported newer row. `tests/import_cli.rs` runs `baton import --limit 1` twice and proves the second pass dry-runs the older session, so the CLI applies `--limit` after removing stored sessions instead of truncating before the scan; it also asserts the `imported N` summary, the `--limit 0` behavior, and a skipped OpenCode export. The idle CPU probe proves the real startup pass stays under the 1.0 percent worst-window budget; on a host with multi-GB Claude and Codex stores it also exercises the scale path.

## Gotchas
- The MCP registry is a file under the Baton home. Adoption never overwrites an entry Baton already owns. MCP and skill discovery use the harness environment overrides, not `BATON_HOME.parent()`, so a custom harness home is not missed.
- Session import is idempotent through `provider_sessions`. Baton archives threads instead of deleting their rows, so the native session key stays present and a later launch does not import it again.
- The background pass scans skill roots on every launch. It runs on its own thread, so the first frame and input stay responsive.
- A large local transcript store can expose the scan even when the composer is quiet. Keep the real harness homes visible to the idle CPU probe for the scale check, and use an isolated `BATON_HOME`; do not isolate the harness homes when reproducing the production scan.
- Each file-backed provider scans at most the newest 500 candidate files (`SESSION_SCAN_LIMIT`), and OpenCode queries at most 500 rows. Raising `--limit` above 500 does not widen the candidate window. Candidate discovery still walks the whole harness directory tree and stats every transcript before sorting, so discovery latency scales with total file count even when `--limit` is small.
- The record cap bounds the number of JSONL records, not an individual line or the parsed Codex records retained for the two-pass dedup. A single very large line can still allocate proportionally to its size.
- `BATON_TEST_NO_AUTO_IMPORT=1` skips the background pass. The session picker probe uses it so a seeded native session is still waiting in the import picker.
- A malformed skill file or harness settings file is treated as absent by the existing readers, so the report counts it as unavailable rather than naming a file error. MCP registry errors are named in the notice. Per-file diagnostics for skills and settings are a separate reader change, not part of this pass.
