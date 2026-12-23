# Import local harness state

## Sub-features
- `/import` first adopts MCP servers, reads skills, and reads model, auth, and permission settings from every local harness, then imports up to 50 recent unimported sessions from Claude Code, Codex, Cursor, Grok, Antigravity, and OpenCode. A session failure does not roll back an MCP server the pass already adopted.
- The completion notice names all four results in one comma-separated sentence, for example `imported 2 local sessions as threads, adopted 3 MCP servers, 14 skills available, 6 harnesses configured`. The session clause counts sessions that could not be read; it does not name them individually.
- An automatic refresh runs on every launch. The first launch also imports up to 10 sessions and writes `.sessions-adopted`; later launches refresh only the read-only state and MCP adoption, so a deleted thread is not recreated.
- An automatic refresh stays quiet only when it imported no session, skipped none, adopted no MCP server, and found no MCP error. A skipped session or MCP error is reported even when nothing changed. A manual `/import` always reports every count, and an MCP adoption failure is reported as an error in the same notice.
- A read-only client skips the background write pass. The startup MCP adoption still runs.
- `LocalSources` carries the Claude, Codex, OpenCode, Cursor, Grok, and Gemini/Antigravity roots plus the extra skill roots. `discover_local_state` owns MCP, skills, and settings discovery; `scanner::import_recent_sessions` owns session import.
- Reports never include an API key value. Settings report only whether a key is present.

## How to get to it (user POV)
Open Baton in a project and type `/import`. The composer shows the command, Enter starts the background pass, and the notice reports sessions, MCP servers, skills, and configured harnesses. Use `/sessions` or `/resume` to choose one session interactively.

## Driving it with verify-baton
```sh
cargo test --locked --lib local_import
cargo test --locked --lib a_local_import_event
cargo test --locked --lib an_automatic_local_import
cargo test --locked --lib import_command
```

The first command covers `discovering_local_state_reports_each_source_without_a_session` and the secret-free report. The TUI tests cover the manual summary, the quiet automatic pass, and the pending guard.

## Gotchas
- The first-launch marker is per Baton home. Deleting it asks the next launch to import sessions again; a manual `/import` does not depend on it.
- The MCP registry is a file under the Baton home. Adoption never overwrites an entry Baton already owns.
- Session import is idempotent through `provider_sessions`; a thread removed from the store is not remembered by the marker, so only the first-launch guard prevents an automatic re-import.
- The background pass scans skill roots on every launch. It runs on its own thread, so the first frame and input stay responsive.
- A malformed skill file or harness settings file is treated as absent by the existing readers, so the report counts it as unavailable rather than naming a file error. MCP registry errors are named in the notice. Per-file diagnostics for skills and settings are a separate reader change, not part of this pass.
