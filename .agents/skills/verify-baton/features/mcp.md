# MCP stdio server

## Sub-features
- Newline-delimited JSON-RPC 2.0 over stdio (`baton mcp`)
- `initialize` echoes the requested protocol version and names `baton`
- `tools/list` exposes 15 tools
- Read-only tools: status, threads, turns, agents, queue, messages, search, latest diff, doctor, processes, orchestration runs, orchestration report
- `baton_fork` creates a new thread or attaches a native Codex/OpenCode session
- `baton_queue` can clear the queue explicitly; everything else is read-only
- `--read-only` hides `baton_fork` and refuses queue clearing; queue listing and every other read tool stay available
- Repeatable `--allow-tool` exposes only the named tools and refuses every other name with `-32003`
- `--tls-cert` and `--tls-key` serve HTTPS; the key must be mode 0600, and TLS conflicts with `--trusted-overlay`
- An HTTP `initialize` returns an `Mcp-Session-Id`; later POSTs must send it, and `DELETE /mcp` ends it
- A POST response is framed as one `event: message` SSE frame when the client's `Accept` header includes `text/event-stream`; JSON stays the default, and a notification keeps its empty 202
- A missing session id is 400, an unknown or ended id is 404, and at most 1,024 sessions stay live
- A session expires after 30 minutes without a request; activity refreshes it, and expired sessions no longer block capacity
- On Unix, SIGHUP reloads the token file; a valid replacement takes effect and an invalid one keeps the current token
- Unknown tools return a tool result with `isError: true` and `unknown baton tool <name>`

## How to get to it
Point an MCP client at `baton mcp`. The server's working directory decides the
default thread for tools that omit `thread`.

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/mcp_probe.py \
  --binary ~/.cargo/bin/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe creates one empty thread with `baton new`, starts `baton mcp` in the
same throwaway cwd, and sends `initialize`, `tools/list`, `baton_status`,
`baton_turns`, `baton_threads`, `baton_agents`, `baton_doctor`, and one unknown
tool. It needs no provider turn or external account. It passes only when the
protocol version echoes, all 15 tools are present, the status, turn, and agent
counts match the seeded thread, doctor has a next action, the unknown tool is an
error, stderr is empty, and the server exits 0.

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
