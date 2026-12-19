# Native fork

## Sub-features
- Codex native fork through the latest answered turn by default
- Codex fork through an explicit terminal provider turn
- OpenCode whole-session native fork
- New native session attached to the baton fork
- Source thread remains unchanged
- Unsupported provider, unsupported turn boundary, or missing session fails with guidance

## How to get to it (user POV)
Create or select a Codex thread with a native session, then run:

```sh
baton fork -t <source> --native --json "branch"
baton fork -t <source> --native --turn 1 --json "branch at turn 1"
```

For OpenCode, use a whole-session fork:

```sh
baton fork -t <source> --native --json "branch"
```

OpenCode native fork does not support `--turn` yet and always forks the whole native session.

## Driving it with the PTY/CLI harness
A temp home has no native session. For a real proof, use a copied state directory or create one short Codex turn first:

```sh
tmp=$(mktemp -d)
cwd=$(mktemp -d)
BATON_HOME="$tmp" target/debug/baton -C "$cwd" exec -p codex "Reply with exactly NATIVE_FORK_OK"
source=$(BATON_HOME="$tmp" target/debug/baton -C "$cwd" threads --json | jq -r '.[0].thread_id // .threads[0].thread_id')
BATON_HOME="$tmp" target/debug/baton -C "$cwd" fork -t "$source" --turn 1 --native --json branch > /tmp/native-fork.json
jq -e '.native == true and .native_session_id and .through_turn == 1' /tmp/native-fork.json
fork=$(jq -r '.thread_id' /tmp/native-fork.json)
BATON_HOME="$tmp" target/debug/baton -C "$cwd" -t "$fork" resume --print
BATON_HOME="$tmp" target/debug/baton -C "$cwd" ps --json | jq -e '.processes == []'
```

The resume line must contain the same native session id returned in the fork JSON.

MCP uses the same helper:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"baton_fork","arguments":{"thread":"<source>","turn":1,"native":true,"title":"mcp native"}}}' \
  | BATON_HOME="$tmp" target/debug/baton -C "$cwd" mcp | tail -1 | jq -r '.result.content[0].text' | jq -e '.native == true and .native_session_id'
```

## Gotchas
- `--native` supports Codex and OpenCode. Claude still fails loudly rather than silently falling back.
- A source thread needs a native provider session. Codex `--turn N` also needs a recorded provider turn id; OpenCode currently refuses `--turn`.
- Without `--turn`, the transcript fork and a Codex native fork both stop at the latest terminal turn with an assistant reply; entire failed or interrupted turns with no reply are omitted. A default native fork rechecks the source before the provider call and verifies the same cutoff identity, the message ids and provider session, in the thread-creation transaction. A rewind that replaces answered messages is refused even when the turn number is unchanged; an explicit `--turn` keeps its named cutoff.
- An OpenCode source with messages after that cutoff is refused, because its whole-session fork cannot drop the tail. Omit `--native` to fork only the transcript. The message bound is checked again in the thread-creation transaction.
- An imported Codex thread with no turn rows has no provider turn id, so a default native fork refuses rather than guessing a whole-session boundary. Use a transcript fork for that thread.
- A native cutoff must belong to the active provider. After switching providers, a default native fork refuses when the latest answer came from another provider; choose an explicit turn from the active provider or omit `--native`. OpenCode has no explicit turn, so omit `--native` there.
- The provider fork runs before the baton thread is created. If baton creation fails, the error reports the native session id so that provider work is not lost.
- The source thread and its provider session are never changed.
- The native fork helper disposes its Codex app-server or OpenCode server; `baton ps --json` must be empty afterwards.
