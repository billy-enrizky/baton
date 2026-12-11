# Harness matrix

## Problem and non-goals

Baton advertises Codex, Claude Code, Cursor, Grok, OpenCode, and Antigravity. A green unit suite does not prove that each installed CLI can start a real turn through Baton with the user's endpoint. This journey drives every advertised harness, records one normalized row per provider, and distinguishes a working turn from an external account block. It does not install or update user tools, change vendor account status, or hide a provider failure behind a generic readiness label.

## Goals

- Prove a real turn through Codex, Claude, Grok, OpenCode, and Antigravity with the custom endpoint and `CODEX_CUSTOM_API_KEY`.
- Claude runs through the Anthropic-compatible custom endpoint with a throwaway config that sets `apiEnv.ANTHROPIC_BASE_URL` and `apiKeyEnv`. With no custom key, the probe falls back to the native subscription state. A credit or usage limit is blocked, not passed.
- Verify Cursor installation, login state, and Baton's explicit preflight rejection of a custom endpoint. Cursor validates vendor credentials, rejects the custom key, and cannot use custom.
- Give every provider the same normalized evidence fields and partial-run behavior.
- Keep Baton database and thread state isolated in a throwaway `BATON_HOME`; OpenCode also gets isolated XDG config, data, state, and cache directories. Codex runs the trivial turn with a read-only sandbox.

## Non-goals

- Installing or updating harness binaries.
- Logging into a vendor account or supplying a missing account credit.
- Treating a capability check as a live turn.
- Persisting API keys or raw provider prompts in the matrix summary.
- Proving Cursor can use the custom endpoint; Cursor validates vendor credentials and rejects the custom key.

## Proposed architecture

`harness_matrix_probe.py` is the entry point. It runs a provider list in order: Codex, Claude, Grok, OpenCode, Antigravity, then Cursor. Codex, Claude, and OpenCode use in-process runners because they need isolated harness config. Claude uses an Anthropic-compatible custom config and records a live turn; without an custom key it records the native subscription state. Cursor uses a capability-only path: it performs a check with a recognized `cursor-agent status` result and a temporary Baton config, and Baton's preflight must reject the custom endpoint before a turn starts. Grok and Antigravity delegate to their focused probes.

The entry point isolates each provider runner and converts a timeout, malformed payload, or process error into a failed row with its configured mode, model, endpoint, and version, then lets the remaining providers run. The entry point writes one normalized JSON file per provider plus `summary.json`. Statuses are `passed`, `blocked`, `skipped`, `capability_verified`, or `failed`. The matrix passes when no row is `failed`; `blocked`, `skipped`, and `capability_verified` are never reported as live passes.

## Sub-features

- Codex runs through the custom Responses endpoint with a throwaway `CODEX_HOME` and the default `sample/deepseek-ai/DeepSeek-V4.1-Flash-1017` model.
- Grok runs through `grok agent stdio` with the custom `/v1` base and `gemini-3.7-flash`.
- Antigravity runs through ACP with the custom Gemini endpoint and the same model.
- OpenCode runs through an isolated OpenAI-compatible provider config and `gemini-3.7-flash`.
- Claude runs through `apiEnv.ANTHROPIC_BASE_URL` and `apiKeyEnv` when an custom key is supplied. Without `--include-claude` the row is skipped; with it the row records the default Claude model, the custom endpoint, and the live result. Without an custom key it falls back to the native subscription check.
- Cursor reports capability verification, unknown status failure, or an explicit login block. Baton rejects its custom endpoint before a turn.
- Every normalized row records provider, mode, version, effective model and endpoint where applicable, turn exit code or null when no turn ran, seconds, redacted response text or bounded error, tracked processes or null when no turn ran, status, reason, and bounded provider detail where useful.

## How to get to it (user POV)

```sh
export CODEX_CUSTOM_API_KEY=...
uv run --no-project python .agents/skills/verify-baton/scripts/harness_matrix_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The default run performs four small custom turns and no live Claude turn. Add `--include-claude` to run a fifth custom turn through the Anthropic-compatible Claude path. The second command below is that consent path; it still needs the key and base URL. `--codex-model` selects the Codex model; `--model` applies to Grok, OpenCode, and Antigravity. Claude uses its harness default, and Cursor performs no model call. `--base-url` is the endpoint root; the matrix appends `/v1` for Codex, Grok, OpenCode, and Cursor, uses the root unchanged for Antigravity, and uses the root for Claude's `ANTHROPIC_BASE_URL`.

## Driving it with the PTY/CLI harness

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/harness_matrix_probe.py \
  --binary target/debug/baton \
  --key-env CODEX_CUSTOM_API_KEY \
  --base-url https://example.com \
  --model gemini-3.7-flash \
  --evidence-dir local_docs/verification/evidence

uv run --no-project python .agents/skills/verify-baton/scripts/harness_matrix_probe.py \
  --binary target/debug/baton \
  --key-env CODEX_CUSTOM_API_KEY \
  --base-url https://example.com \
  --include-claude \
  --evidence-dir local_docs/verification/evidence
```

The second command is the explicit Claude consent path over custom. Evidence lands in one `harness-matrix-<timestamp>-<unique>` directory. The focused Grok and Antigravity probes also keep their own evidence directories.

## Pass contract

A live pass requires turn exit 0, the expected exact text, no provider error, and no tracked processes. A blocked row requires an explicit external cause such as `cursor-agent login`, a Claude credit or rate limit, or an custom rate limit. A skipped row is an intentional policy gate. Cursor's `capability_verified` row proves installation, a recognized vendor login status, and Baton's preflight rejection of a custom Cursor endpoint only, not a live turn. Unrecognized Cursor status output is failed.

## Live run log

Each row records one matrix run against an installed binary. A `passed` cell carries the live turn time in seconds. A `blocked` cell names the external cause.

| Date | Binary | Codex | Claude | Grok | OpenCode | Antigravity | Cursor |
|---|---|---|---|---|---|---|---|
| 2026-12-11 | v0.4.202 | passed 1.7s | passed 4.7s | passed 6.2s | passed 3.7s | passed 2.8s | blocked (cursor-agent login required; Baton rejects a custom endpoint) |

## Risks and mitigations

| Risk | Mitigation |
|---|---|
| A provider echoes a secret into output | The matrix and focused probes replace the configured key value with `[redacted]` in text, errors, status output, and saved stdout. The matrix stores bounded normalized fields rather than full turn stdout. Evidence remains local and must not be attached to a public PR without review. |
| A harness hangs | Each turn has a 180-second timeout and each focused probe has a 240-second timeout. On timeout, the matrix terminates that command's process group, writes a failed row, and continues with the remaining providers. The total run can still approach the sum of those timeouts. |
| A harness is missing or broken | The provider row fails with its version or bounded error. Missing installation is not converted into an account block. |
| An endpoint or model changes | Every custom-backed row records its effective model and endpoint; Claude records its custom endpoint and default model, or its native subscription state when no key is supplied; Cursor records its attempted endpoint. A failure is reproducible from the summary and the recorded arguments. |
| Live runs spend account quota or hit a rate limit | The default matrix skips Claude and performs no Cursor turn. The four custom turns are small. An explicit rate-limit response becomes blocked, not passed. `--include-claude` is explicit consent, not a default, and the Claude check clears ambient API and cloud-provider overrides. |
| Concurrent runs collide | The matrix directory includes a timestamp and random suffix, and focused-probe evidence now lives inside it. |
| Claude auth output changes | On the native-subscription fallback, only explicit logged-out JSON becomes blocked. A nonzero status, malformed JSON, or unexpected shape becomes failed. The custom path does not read that status. |
| Cursor's status output changes | Only recognized logged-in or logged-out text is accepted. Unknown output is failed, not `capability_verified`. |
| A harness writes outside its temporary cwd | Codex gets a throwaway `CODEX_HOME` and read-only sandbox; OpenCode gets throwaway XDG config, data, state, and cache; Baton database and thread state use a throwaway `BATON_HOME`. Claude, Grok, Antigravity, and OpenCode still read vendor configuration or may access the host filesystem according to their own policy. Run the matrix only in a workspace where a provider turn is acceptable. |

## Alternatives considered

- **One uniform subprocess probe for all six.** Rejected because Codex, Claude, and OpenCode need isolated harness configuration or a consent gate that the focused probe contract does not expose. The hybrid reuses the two existing live probes for Grok and Antigravity and keeps provider-specific setup near its runner.
- **Run Claude by default.** Rejected because the verification skill forbids an unapproved live Claude turn. The opt-in preserves the check without surprising quota use. When enabled with an custom key, Claude uses the Anthropic-compatible gateway, not the native subscription.
- **Require a live Cursor turn.** Rejected because Cursor rejects the custom endpoint and the installed account may not be logged in. A capability check still proves the adapter's actionable behavior and error.
- **Fixture-only coverage.** Rejected because fixtures cannot prove the installed CLI, endpoint, model, or account path. Unit and adapter fixtures remain the CI gate; this matrix is a local live proof.

## Gotchas
- Codex's workspace sandbox keeps `.git` read-only under `--full-auto`, so an exec child cannot run `git add` or `git commit`. Reproduced in a main checkout, a linked worktree, and Codex's own CLI with `sandbox_workspace_write.writable_roots` set to the git directory; only `--yolo` allowed the commit. This is a sandbox property, not a Baton bug.

- Cursor validates vendor-issued credentials and cannot use the custom endpoint. It rejects the custom key before Baton starts a turn. Use `cursor-agent login`; do not put the custom key in a Cursor provider override.
- Claude Code uses the custom gateway through `ANTHROPIC_BASE_URL` plus `ANTHROPIC_API_KEY`; Baton stores the endpoint in `apiEnv.ANTHROPIC_BASE_URL`. Native subscription is the fallback when no custom key is supplied. An account with no credit is an external block, not an custom failure.
- OpenCode accepts a custom OpenAI-compatible provider through its own config; Baton does not map a custom base URL for OpenCode.
- Codex Gemini requests fail at custom with an unsupported `prompt_cache_key` parameter. Keep the known Codex custom model or add a harness-specific request option before changing the matrix default.
- Never print the API key. The script records the source variable name only and redacts the value from captured output.
- Python 3.10 or newer is required. Use `uv run --no-project python`; a bare `python3` on macOS 3.9 exits with a version message before any harness starts.

## Configured agent launch

`baton -p <agent>` must start that agent, not the default harness. The probe
writes a throwaway config and a fake ACP agent, launches the TUI with
`-p fake`, asserts the banner names `fake/fake-model`, sends one prompt, and
expects the fake reply `ZQ7`. It costs no model turn.

```sh
.agents/skills/verify-baton/scripts/tui_agent_provider_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

## Orchestrate dispatch and worker deep dive

The coordinator row is set on the submit frame. Each worker reserves its own
thread before the harness process starts, and `/workers` opens that thread while
the worker is still running. In live mode the probe writes a one-task plan, runs a
real Codex worker, and asserts that the coordinator row and the worker row
appear within one second, that the picker shows the worker thread, and that
opening it shows the worker's own reply.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/orchestrate_worker_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The live probe writes `answer.txt` into the source repo and asks the worker to read it. The expected `42` is not in the prompt, so the worker must use the file and the echoed task cannot satisfy the final marker.

`--fake-codex` puts a scripted app-server first on `PATH`, writes a two-task
plan, and checks both dispatch rows plus the picker and thread row inside the
same one-second budget. Each worker sends `WORKER_LIVE`, waits for the probe to
open the worker thread, then stores `WORKER_DONE`. The worker also emits an
`echo DEEP_TOOL` tool call. The probe fails unless the tool row and live marker
appear within `--max-deep-dive-ms`, the live marker arrives before the stored
reply, and that stored transcript replaces it. It spends no model turn, so the
nightly Performance workflow runs this mode.

```sh
.agents/skills/verify-baton/scripts/orchestrate_worker_probe.py \
  --binary target/debug/baton --fake-codex --max-dispatch-ms 1000 --max-deep-dive-ms 1000
```

The configured-agent probe also enforces the one-second sync budget. It waits
750 ms for the warm runtime, types one prompt, and fails when the fake reply is
not on screen within 1000 ms.

`orchestrate_harnesses_probe.py` sends one plan task to Codex, Claude, ACP, and
OpenCode at once. It installs the same scripted adapter family binaries, then
requires every worker row and every deep-dive thread row within 1,000 ms of the
`/workers` command. The scripted workers stay gated open until the deep dive is
opened, so the probe exercises the running state, not a completed report. It
opens the Claude worker and checks its reply. The nightly Performance workflow
runs the scripted orchestrate, all-harness reply, and
all-harness orchestrate probes, so a submit, dispatch, deep-dive, or render
regression fails a job instead of relying on a hand run.

## Answer-to-screen sync for every adapter family

This probe runs one single-harness TUI for each adapter family: a scripted
Codex app-server, Claude CLI, ACP harness, and OpenCode server. Baton renders
the Thinking spinner after submit. Each fake sends a tool row named `SYNC_TOOL`,
then sends the non-prompt reply marker `SYNC_OK`. The fake records the tool and
text emit times. The probe fails when Baton takes more than 500 ms to render the
spinner, or when a tool row or the final reply reaches the screen more than
1,000 ms after its emit time. It also records submit-to-screen latency so model
time is not reported as app sync.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/harness_reply_sync_probe.py \
  --binary target/debug/baton --max-sync-ms 1000 --max-spinner-ms 500
```

The four adapter families cover the six built-in harnesses because Cursor,
Grok, and Antigravity share the ACP adapter. The probe spends no model turn.

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/tui_agent_provider_probe.py \
  --binary target/debug/baton --max-reply-ms 1000
```

A separate local probe, `real_codex_sync_probe.py`, timestamps real Codex app-server output through a `codex` shim. It checks the same 500 ms spinner and 1,000 ms tool and reply budgets on a live custom turn without putting either marker in the prompt. The zero-cost matrix remains the CI gate; the live probe is an integration proof.

```sh
test -n "$CODEX_CUSTOM_API_KEY" || { echo "set CODEX_CUSTOM_API_KEY"; exit 1; }
uv run --no-project python .agents/skills/verify-baton/scripts/real_codex_sync_probe.py \
  --binary target/debug/baton --max-sync-ms 1000 --max-spinner-ms 500
```
