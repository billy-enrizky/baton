# Import local harness state

## Sub-features
- `/import` first adopts MCP servers, reads skills, and reads model, auth, and permission settings from every local harness, then imports up to 50 recent unimported sessions from Claude Code, Codex, Cursor, Grok, Antigravity, and OpenCode. A session failure does not roll back an MCP server the pass already adopted.
- The completion notice names all four results in one comma-separated sentence, for example `imported 2 local sessions as threads, adopted 3 MCP servers, 14 skills available, 6 harnesses configured`. The session clause counts sessions that could not be read; it does not name them individually.
- An automatic refresh runs on every launch: it imports up to 10 unimported sessions, then refreshes MCP adoption, skills, and settings. The session scan skips every key already in `provider_sessions`, so an archived thread is never recreated.
- An automatic refresh stays quiet only when it imported no session, skipped none, adopted no MCP server, and found no MCP error. A skipped session or MCP error is reported even when nothing changed. A manual `/import` always reports every count, and an MCP adoption failure is reported as an error in the same notice.
- A read-only client skips the background write pass. The startup MCP adoption still runs.
- `LocalSources` carries the Claude, Codex, OpenCode, Cursor, Grok, and Gemini/Antigravity roots plus the extra skill roots and the MCP sources. MCP sources and the Cursor, Grok, Antigravity, and Gemini skill roots resolve the same environment-aware homes as sessions and settings, so a custom `BATON_HOME` does not hide a custom harness home. `discover_local_state` owns MCP, skills, and settings discovery; `scanner::import_recent_sessions` owns session import.
- The browser workspace runs the same import on connect. Local details lists imported sessions with an Open action, then skills, harness settings, and adopted MCP server names. Opening a session loads its stored messages through the existing thread cursor.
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
```

The first command covers `discovering_local_state_reports_each_source_without_a_session` and the secret-free report. The TUI tests cover the manual summary, the quiet automatic pass, the pending guard, and two launch passes where the first imports one session and the second imports none.

## Gotchas
- The MCP registry is a file under the Baton home. Adoption never overwrites an entry Baton already owns. MCP and skill discovery use the harness environment overrides, not `BATON_HOME.parent()`, so a custom harness home is not missed.
- Session import is idempotent through `provider_sessions`. Baton archives threads instead of deleting their rows, so the native session key stays present and a later launch does not import it again.
- The background pass scans skill roots on every launch. It runs on its own thread, so the first frame and input stay responsive.
- `BATON_TEST_NO_AUTO_IMPORT=1` skips the background pass. The session picker probe uses it so a seeded native session is still waiting in the import picker.
- A malformed skill file or harness settings file is treated as absent by the existing readers, so the report counts it as unavailable rather than naming a file error. MCP registry errors are named in the notice. Per-file diagnostics for skills and settings are a separate reader change, not part of this pass.
