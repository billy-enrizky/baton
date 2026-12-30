# Set up Baton

Baton drives harness CLIs that you install and authenticate yourself. A harness is the coding agent CLI you already use, such as Codex, Claude Code, Cursor, Grok, OpenCode, or Antigravity. This guide covers the first run, provider login, API billing, custom endpoints, roles, MCP, skills, memory, and common failures.

## What Baton needs from you

Baton needs no account of its own and sends no telemetry. It runs your harness CLIs with your credentials.

Required for a turn: one harness CLI on `PATH`, either signed in with `baton login <provider>` (or `/login` inside the workspace) or pointed at an API key with `/auth <provider> api`. The tables below list the login command and the key variable for each harness.

Optional, only for the features that use them:

| Tool or setting | Needed for |
|---|---|
| Authenticated `gh` | `/git checks`, `/git pr`, `/git review`, `/git merge`, `/task`, and worker pull requests from an orchestration report. The rest of `/git` works without it. |
| `rg` | `/files` and `/grep`. Without it, `/files` falls back to `git ls-files` and `/grep` falls back to `git grep` inside a repository. |
| `VISUAL` or `EDITOR` | Opening a file from `/files`, `/grep`, or `/memory`. |
| An MCP server | Whatever you add with `/mcp`; nothing is configured for you. |

Costs belong to the harness provider: a subscription for the harness login, or usage billed to the API key. A custom endpoint, including an internal gateway, carries that provider's terms. Baton adds no fee, no hosted service, and no background account.

## First run

```sh
baton
```

The TUI opens in the configured default session mode, which is orchestrate until you change the global default with `/settings` or `"defaultMode": "single"` in `config.json`. `/orchestrate off` changes only the current thread. Run `baton doctor` to see every harness binary, its active profile, auth mode, the Baton config files, database size, thread count, and tracked provider processes. For subscription billing, run `baton login <provider>` once for each harness you want to use, or type `/login` inside the workspace. API-key setups can skip the login.

## Provider login

Inside the workspace, `/login` opens the same choice as a picker. It runs the selected harness login, which opens that harness's browser sign-in, then returns to Baton with the result.

`/logout` opens a sign-out picker, and `baton logout <provider>` runs the same action from a terminal. Codex, Claude Code, Cursor, Grok, and OpenCode clear their own stored credentials. Antigravity has no CLI logout, so Baton removes only its two isolated token files and keeps the rest of the profile. A successful sign-out also clears every stored native session for that provider across threads, so the next turn starts fresh; other providers keep their sessions.

| Provider | Command | Notes |
|---|---|---|
| Codex | `baton login codex` | Runs `codex login`; the harness opens the browser. |
| Claude Code | `baton login claude` | Runs `claude auth login --claudeai`, the browser subscription page. |
| Cursor | `baton login cursor` | Runs `cursor-agent login`; Baton clears `NO_OPEN_BROWSER` for this sign-in, so the browser window opens. |
| Grok | `baton login grok` | Runs `grok login --oauth`, the browser loopback flow. |
| OpenCode | `baton login opencode` | Runs `opencode auth login`; choose a provider, then finish in the browser. |
| Antigravity | `baton login antigravity` | Answers `agy`'s ACP Google sign-in. The harness opens the browser. |

`baton auth <provider> subscription` from an interactive terminal saves the mode and starts the same sign-in. In a script or pipe it prints the handoff instead of waiting for a browser flow.

## Add a configured ACP agent

`/switch` lists the built-in harnesses and every configured agent. Press `a` to add a command, arguments, and optional model by hand. Press `s` to search the ACP Registry. Enter imports an npx or uvx entry with its exact command, args, and environment. Enter on a binary entry downloads the archive for this machine after checking its SHA-256, rejects a missing checksum, a zip, an unsafe path, a symlink, or a hard link, installs under `BATON_HOME/acp-registry/<id>/<version>/<target>/`, and writes the configured agent. A new agent is marked `restart to load` until the next Baton start. From a shell, `baton registry --install <id> [--json]` performs the same binary install and prints the target and configured command.

## API billing

Each provider can run on its harness login or an API key. `/auth` opens a scrollable picker with a subscription row and an API row for every harness. The API row names the key variable and says `key` or `missing`, so you can see what Baton will read before you switch.

Choosing subscription saves the mode and then starts that harness's own browser sign-in. Codex runs `codex login`, Claude Code runs `claude auth login --claudeai`, Cursor runs `cursor-agent login`, Grok runs `grok login --oauth`, OpenCode runs `opencode auth login` and opens its provider picker first, and Antigravity answers its ACP `authenticate` request for Google sign-in.

Choosing API opens a source picker with `direct API key`, `Amazon Bedrock`, `Vercel AI Gateway`, `Azure OpenAI`, and `third-party endpoint`, in that order. Every row is a guided form, so you never have to remember a variable name:

| Source | Applies to | What Baton stores |
|---|---|---|
| Direct API key | every harness | the key in the provider entry |
| Amazon Bedrock | Claude Code | `CLAUDE_CODE_USE_BEDROCK=1`, `AWS_REGION`, and an optional `AWS_PROFILE`; the AWS credential chain supplies the credential |
| Vercel AI Gateway | Claude Code, Codex | the gateway key and an endpoint, prefilled with the gateway URL |
| Azure OpenAI | Codex | the key and an OpenAI-compatible endpoint |
| Third-party endpoint | Claude Code, Codex, Grok, Antigravity | the key and an endpoint |

A source that a harness cannot use stays visible with the reason, for example `Amazon Bedrock | unavailable: Bedrock is a Claude deployment only`. Baton writes nothing until every required field validates. Keys are typed into a masked field, never printed in a notice, and stored in `config.json` with owner-only permissions on Unix. The entry also records `apiSource` and, for gateways, an `apiEnv` map, so `/status`, `baton doctor`, and the picker agree on the recipe.

| Provider | Key variable |
|---|---|
| Claude Code | `ANTHROPIC_API_KEY` |
| Codex | `OPENAI_API_KEY` |
| Cursor | `CURSOR_API_KEY` |
| Grok | `XAI_API_KEY` |
| OpenCode | `OPENCODE_API_KEY` |
| Antigravity | `GEMINI_API_KEY` |

Set the key in the environment or `~/.baton/config.json`; Baton also reads Claude and Codex settings. A config-file key wins over a harness key, which wins over the environment variable. Run `baton secret check` to see which source supplied each key without printing it; `--json` emits one row per provider, including the saved recipe and whether it can start a turn. A Bedrock entry reports `ready (Amazon Bedrock)` instead of a missing key. Then choose the API row and fill the source form. The CLI form is `baton auth <provider> api`, which writes the mode only after a key or a supported Bedrock recipe resolves, and after an endpoint resolves for endpoint-based recipes; `/auth <provider>` opens a two-row picker for that harness with the current mode marked, and it writes nothing until you choose a row. `/auth` and `/auth <provider>` remain readable while work is running; changing a mode waits until the turn or orchestration ends.

To keep more than one account or gateway for the same harness, define named profiles and switch with `/profile`. Selecting a profile, pressing `e`, and choosing api opens the same guided credential picker as `/auth`, scoped to that profile. The provider entry stays the default:

```json
{
  "codex": { "mode": "subscription" },
  "activeProfiles": { "codex": "work" },
  "profiles": {
    "codex": {
      "work": { "mode": "api", "api_key_env": "WORK_OPENAI_KEY" }
    }
  }
}
```

`/profile` opens a provider picker, `/profile codex` lists `default` and every named profile, `n` in the scoped picker clones the selected row into a new profile, `e` edits the key variable, inline key, endpoint, billing mode, or (for Codex) the native Codex profile of the selected row, `r` renames the selected named profile, `d` deletes it after confirmation, and `/profile codex default` clears the choice.

For Codex, set `codexProfile` on the provider entry or a named profile to bind a native profile from `~/.codex/<name>.config.toml` (or `$CODEX_HOME/<name>.config.toml`):

```json
{
  "profiles": {
    "codex": {
      "litellm-ergo": { "mode": "api", "apiKeyEnv": "LITELLM_API_KEY", "codexProfile": "litellm-ergo" }
    }
  },
  "activeProfiles": { "codex": "litellm-ergo" }
}
```

Baton converts the profile's allowlisted settings into `codex app-server -c` flags on every spawn, fork, resume, compact, and orchestrated coordinator launch; `mcp_servers`, `model_providers`, and secret-bearing keys stay in the base Codex config and are refused in the profile. A non-OpenAI `model_provider` keeps the provider's `env_key` in the inherited environment (for example `LITELLM_API_KEY`) and uses `apiKeyEnv` so `/auth` and `baton secret check` see it. Editing the binding clears the thread's native Codex session on the next turn, and old cooldowns, sign-outs, rate-limit snapshots, and model cache entries are ignored. The editor also opens on `default`, masks an inline key, rejects a key variable with characters outside ASCII letters, digits, and `_`, or a URL that is not absolute `http` or `https`, and waits for running work to finish. A rename moves the config entry, global choice, profile-specific `defaultModels` entry, matching thread pins, native sessions, and model cache. Deletion moves matching thread pins to the provider entry, detaches native sessions opened under that profile (they are invalidated on the next turn), removes its model cache, and drops its profile-specific `defaultModels` entry; `default` cannot be renamed or deleted. Each thread pins the profile it first used for a provider, so changing the global profile affects new threads while an existing thread keeps its account; `/profile` retargets the current thread. A `defaultModels` entry keyed `<provider>/<profile>` overrides the provider default for that profile. The banner and `/status` name the pinned profile. A switch applies to the next turn and waits for running work to finish; it leaves the current thread's session stale so a session opened under the old account is not resumed and the next turn starts fresh with a handoff. `baton resume`, a native fork, and a native rewind refuse a session from another profile. Profile names use ASCII letters, digits, `_`, and `-`; `default` is reserved for the provider entry.

Baton reads a provider-neutral variable when you set `apiKeyEnv`. The child still receives the harness-native variable:

```json
{
  "antigravity": {
    "mode": "api",
    "apiKeyEnv": "MY_GATEWAY_KEY",
    "apiBaseUrl": "https://your-gateway.example.com"
  },
  "defaultModels": { "antigravity": "gemini-3.7-flash" }
}
```

Antigravity runs as `agy acp`. Its base URL is the endpoint root because `agy` appends `/v1beta`; do not add `/v1`. A subscription profile serves the model families that `agy` reports, such as `gemini-4-neon`, and `/model` lists them live. The `defaultModels` example above applies to a gateway profile.

Grok uses the same shape with the OpenAI-compatible `/v1` base. Baton spawns `grok agent stdio` and maps the base URL to `GROK_XAI_API_BASE_URL` and `GROK_MODELS_BASE_URL`:

```json
{
  "grok": {
    "mode": "api",
    "apiKeyEnv": "MY_GATEWAY_KEY",
    "apiBaseUrl": "https://your-gateway.example.com/v1"
  },
  "defaultModels": { "grok": "gemini-3.7-flash" }
}
```

Cursor runs as `cursor-agent acp` and rejects a custom endpoint. Use `cursor-agent login`.

OpenCode reads its own `opencode.json` for a custom provider. Baton does not map an OpenCode base URL. Keep the CLIs current with `grok update`, `cursor-agent update`, and `opencode upgrade`.

## Config file

`~/.baton/config.json` stores Baton overrides. Set `BATON_HOME` to use a different directory. The file is written with owner-only permissions on Unix. Settings, auth, profile, keymap, and CLI writes take a per-home `config.lock` lease across the load, change, and save on Unix and Windows, so two Baton processes cannot drop each other's change; a lease that stays busy for five seconds reports `config_lock_busy`. Reads stay unlocked. `/auth` and `/settings` refuse a malformed file instead of replacing it, so a hand-edit error never deletes your keys.

A repository can set its own terminal command in `baton.json`:

```json
{"terminal":{"shell":"npm","args":["run","dev"],"cwd":".","env":{"NODE_ENV":"development"}}}
```

The first bare `/term` shows the command, directory, and environment names and asks for terminal trust. `y` records a separate terminal trust digest and audit row, and later runs open directly until `baton.json` changes. Setup trust is separate, so approving the terminal never approves `worktree.setup`. `/term <command...>` bypasses the project section. A malformed or unsafe section is reported instead of being ignored.

Useful top-level keys:

```json
{
  "defaultProvider": "claude",
  "defaultMode": "single",
  "notifications": { "bell": false },
  "defaultModels": { "claude": "claude-sonnet-5-5" },
  "codex": { "apiKeyEnv": "OPENAI_API_KEY" },
  "antigravity": {
    "mode": "api",
    "apiKeyEnv": "MY_GATEWAY_KEY",
    "apiBaseUrl": "https://your-gateway.example.com"
  }
}
```

`defaultMode` accepts `orchestrate` or `single`. Provider keys use the provider name as the key. Unknown provider and notification fields survive a write. With `notifications.bell` on, Baton rings on turn end, an approval, and a provider question; a two-second limiter mutes a burst.

## Managed policy

A machine administrator can cap the permission mode and lock global settings. Put one JSON file at `/etc/baton/policy.json` on Linux, `/Library/Application Support/Baton/policy.json` on macOS, or `C:\ProgramData\Baton\policy.json` on Windows, or point `BATON_POLICY_FILE` at one for a portable install.

```json
{
  "schemaVersion": 1,
  "organization": "Example Corp",
  "supportUrl": "https://it.example.com/baton",
  "settings": {
    "defaultMode": { "value": "single", "locked": true },
    "notificationsBell": { "value": false, "locked": true },
    "scheduleMissedRun": { "value": "skip", "locked": true }
  },
  "limits": {
    "maxPermissionMode": "acceptEdits",
    "allowedProviders": ["claude", "codex"],
    "allowConfiguredAgents": false,
    "allowRemote": false,
    "updates": {
      "mode": "auto",
      "feedUrl": "https://updates.example.com/baton/manifest.json"
    }
  }
}
```

`maxPermissionMode` accepts `plan`, `default`, `acceptEdits`, or `bypassPermissions`. `settings` manages `defaultMode`, `notificationsBell`, `scheduleMissedRun`, `autoMemory`, and `deleteOldToolCalls`. `"locked": true` enforces the value: `/settings` marks the row, refuses a change, and names the locked value. `"locked": false` supplies a default the user can override, and a user write then wins. New sessions created without an explicit mode and `/new` use the locked value first, then the user config, then an unlocked policy default. The terminal bell and host schedule scan follow the same order. `baton new --mode <mode>` keeps its explicit mode, and `/task` starts single-harness unless the user config or policy supplies a different default mode. `limits.allowedProviders` lists the built-in harnesses that may start a turn; absent means every harness. When it is set, configured ACP agents are denied unless `limits.allowConfiguredAgents` is true. `/switch` and `/multi` mark and refuse a denied harness, the planner sees only allowed harnesses, and every turn path, including exec, attach, MCP send, and orchestration workers, refuses a denied thread before the harness starts. `limits.allowRemote: false` refuses `serve`, `attach`, grants, MCP HTTP, detached host start, and every `--ssh` command; the local TUI and local CLI stay available. `limits.updates.mode: "off"` refuses `baton update`; `"auto"` or an absent mode leaves the updater available. `limits.updates.feedUrl` points at a JSON manifest with one archive for this target. `baton update` verifies the manifest URL, archive SHA-256, and the new binary's `--version` before replacing the Unix executable; Windows keeps using the installer. Without a feed, the updater keeps using Homebrew or Cargo. An invalid, unknown-key, symlinked, empty, or duplicate provider allowlist stops Baton instead of running without it. `BATON_POLICY_FILE` is used only when no platform policy is installed; if both are present, Baton refuses to start. `baton policy check <file>` validates a policy; `baton policy show` prints the installed organization, fingerprint, cap, locked settings, allowed providers, configured-agent state, remote-access state, and update mode and feed. The policy file is readable by local users, so do not put secrets in it.

### Host the policy remotely

Deploy a pointer once, then change the policy by replacing one file on a web server.

1. Create a signing key: `openssl genpkey -algorithm ed25519 -out key.pem`, then `openssl pkey -in key.pem -pubout`. Keep `key.pem` private.
2. Sign the policy and publish the token at an `https` URL that needs no sign-in and does not redirect: `baton policy sign policy.json --key key.pem --url https://it.example.com/baton.jwt > baton.jwt`.
3. Put the pointer in the policy file, or point `BATON_POLICY_FILE` at it. It has `remote` instead of `settings` or `limits`, and `baton policy check` on the pointer confirms the published policy works without reading or writing the saved copy.

```json
{
  "schemaVersion": 1,
  "organization": "Example Corp",
  "remote": {
    "url": "https://it.example.com/baton.jwt",
    "publicKeys": ["-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----"]
  }
}
```

Baton downloads the policy at every start, verifies its type, Ed25519 signature, and `aud` against the pointer URL, and applies its claims. If it cannot download or use the policy, it applies the last copy that worked from `BATON_HOME/managed-policy.jwt`. With no such copy, it refuses to start, so make sure each machine can reach the URL the first time. To start without restrictions in that case instead, add `"required": false` to `remote`; the saved copy is in the user's home folder, so a user who deletes it and blocks the URL gets around the policy.

To change the signing key, deploy both public keys in `publicKeys`, publish a policy signed with the new key, then remove the old one. A key that does not parse is skipped while another pinned key still works. An earlier policy you signed for the same URL is still accepted because its audience and signature still match.

The update manifest has one asset for the running target:

```json
{
  "schemaVersion": 1,
  "version": "0.4.80",
  "assets": {
    "aarch64-apple-darwin": {
      "url": "https://updates.example.com/baton/v0.4.80/baton-aarch64-apple-darwin.tar.gz",
      "sha256": "<64 hexadecimal characters>"
    }
  }
}
```

The archive contains one regular `baton` file. Relative asset URLs resolve against the manifest URL. The feed and every redirect must use HTTPS, except for a loopback HTTP test feed. A checksum or version mismatch leaves the current binary untouched, and a manifest older than the running version is refused. A custom feed replaces the Unix executable directly, so use it only on installs the administrator owns; Windows uses the installer.

## Roles

Baton has four roles: orchestrator, planner, implementor, and reviewer. Defaults are Claude `claude-opus-5-5` for orchestrator and planner, Codex `gpt-6.2-sol` for implementor, and Codex `gpt-6.2-astra` for reviewer. The coordinator turn uses the planner role's provider and model, with both the orchestrator and planner prompts; matching worker tasks use the implementor role. After every completed worker that has a commit, the reviewer role reads that commit and answers `APPROVE` or `REQUEST_CHANGES`; only an approved commit can be integrated or shipped. `/roles` shows the resolved rows and Enter shows the provider, model, effort, prompt source, config source, and parsed hook events. `baton roles --json` exposes the same registry. A follow-up question can return a reply-only plan with no tasks; Baton settles it as completed with no worker or worktree. The TUI passes the previous orchestration answer into the planner, and a plan with both a reply and tasks is rejected. After a coordinator-planned run settles, the orchestrator role gets one read-only turn to write the user-facing answer; it becomes the run summary and the thread reply. This spends one extra coordinator turn for a run with tasks. A reply-only run uses the planner reply and skips the extra turn. A plan-file run, a cancelled run, or a failed orchestrator turn keeps the planner summary, and the answer never changes the run verdict.

Override models in `~/.baton/roles.json`:

```json
{
  "schema_version": 1,
  "review": true,
  "roles": {
    "orchestrator": { "provider": "claude", "model": "claude-opus-5-5" },
    "planner": { "provider": "claude", "model": "claude-opus-5-5" },
    "implementor": { "provider": "codex", "model": "gpt-6.2-sol" },
    "reviewer": { "provider": "codex", "model": "gpt-6.2-astra" }
  }
}
```

`review` defaults to `true`. Set it to `false` to skip the reviewer turn; a skipped review does not block integration or shipping. The run reports each worker's review status as `approve`, `request_changes`, `pending`, `failed`, or `skipped`, and a run with a blocking review finishes as `needs_review`. A follow-up commit marks the review `pending` until the reviewer reads the new commit.

A role must set `provider` and `model` together. `effort` is accepted only for a provider that supports reasoning effort. Malformed JSON, a partial provider/model pair, an unknown provider, an unknown hook event, an empty hook command, or a timeout outside 1 to 300 seconds fails closed. Declared `before_plan`, `after_plan`, `before_implement`, and `after_implement` hooks run in that order with the declared timeout: a failing plan hook aborts the run, a failing `before_implement` hook fails the task before the worker starts, and a failing `after_implement` hook fails the task before its commit. `before_review` runs before the reviewer turn and `after_review` runs after the verdict; a failing review hook records `failed` for that worker and blocks integration and shipping.

To run every role on Codex with DeepSeek V4.1 Flash:

```json
{
  "schema_version": 1,
  "roles": {
    "orchestrator": { "provider": "codex", "model": "deepseek-v4.1-flash" },
    "planner": { "provider": "codex", "model": "deepseek-v4.1-flash" },
    "implementor": { "provider": "codex", "model": "deepseek-v4.1-flash" },
    "reviewer": { "provider": "codex", "model": "deepseek-v4.1-flash" }
  }
}
```

`/roles` and `baton roles --json` show the resolved rows, so a partial or malformed override is visible before a run.

Override a prompt by creating `~/.baton/roles/orchestrator.md`, `planner.md`, `implementor.md`, or `reviewer.md`. Prompts are capped at 6 KiB. The built-in worker preamble stays first; user role text cannot move it.

Hooks are declared in the same file:

```json
{
  "hooks": {
    "before_plan": [{ "argv": ["./scripts/prepare-plan.sh"], "timeout_secs": 30 }]
  }
}
```

Known events are `before_plan`, `after_plan`, `before_implement`, `after_implement`, `before_review`, and `after_review`. Hook declarations are validated and shown by `/roles`, and all six events run with the declared timeout.

## MCP, skills, and memory

- `/mcp` lists, adds, removes, or syncs MCP servers. `baton mcp` exposes Baton state over stdio, or over HTTP with `--http <addr> --token-file <path>`; its stdio server exposes `baton_orchestration_start`, which starts one run with `confirm: true`, applies the server permission flags including `--yolo`, records the permission mode in the request audit digest, blocks other tools until the run settles or times out unless `async: true` returns the run id at once and leaves a detached `baton orchestrate --run-id` process running it, and `baton_orchestration_settle`, which records a verdict and closes open tasks and turns unless the verdict is completed; a start retry creates a distinct run because there is no idempotency key, and its plan-file check does not defend against a concurrent writer that swaps the file after validation; `baton_orchestration_wait` blocks until a run leaves running status or its timeout expires, then returns its status and, when settled, its report; an id with no row yet is pending and times out as `starting`; it takes a positive timeout, defaults to 60 seconds, caps at 600, returns `settled`, `timed_out`, and `waited_ms`, blocks the stdio loop; over HTTP it runs on a worker thread with a read-only store handle, so other tools keep answering; `--read-only` hides the start and settle tools; HTTP tokens can be scoped with repeatable `--scope read|operate|admin`; `--scope` requires `--http`, the highest scope wins, no scope means all scopes, and `--read-only` cannot combine with `--scope`. Read keeps read tools, operate adds fork and send, and admin adds queue clear and every HTTP-available mutating tool; `baton_orchestration_start` stays stdio-only. `baton_queue` stays visible to a read token, and clear is refused at call time; repeatable `--allow-project <path>` restricts send, fork, and queue clear to threads under those canonical roots; a daily accepted-start budget can be set with `"mcp": {"maxStartsPerDay": N}` or `baton mcp --max-starts-per-day N`; N is 1 to 1000, omitting it or setting `0` in the config means no limit, and the server refuses starts after that many accepted requests since 00:00 UTC; a malformed config refuses starts; the token file must be mode 0600, and a non-loopback bind needs `--trusted-overlay` because the transport is plain HTTP. `baton serve` claims the store, runs recovery, and listens on `BATON_HOME/serve.sock` (0600, same-user only) until SIGINT or SIGTERM; `baton host start` runs it detached so schedules keep firing after the terminal closes, `baton host status` reports the verified claim, and `baton host stop` signals only the matching process. `host start` and `host stop` are macOS and Linux only; Windows uses `serve --stdio`. `--stdio` serves the spawner pipe and answers newline-delimited `ping`, `claim-info`, and `status` requests instead; `--socket <path>` overrides the socket path. Socket requests need a live grant id and secret with the scope their command needs: `read` for status, messages, threads, approvals, questions, and queue listing; `operate` for submit and queue delete; `approve` for respond and answer. `ping` is the only request without one. `baton grant list` shows grants without their secrets, `baton grant renew <id> [--days N]` extends one without shortening its window or rotating its secret, and `baton grant revoke <id>` deletes one. `baton audit list [--limit N] [--json]` shows the append-only audit events, including the target that names what changed. Grant mint, renewal, or revoke commits with its audit row in one transaction, every accepted turn records a `turn.submit` row without its prompt text, every approval answer records an `approval.decide` row and every question answer records a `question.answer` row before they are sent, an answer that cannot be recorded is denied or sent empty, successful git actions record a `git.*` row with their sha or pull request number, a saved global setting records a `settings.write` row named by its key, orchestration start and settle record `orchestration.*` rows named by the run id, and an MCP start request records a separate `orchestration.start_request` row named by the request id, governed memory writes record `memory.*` rows named by the memory id, and MCP fork or queue clear records the stdio spawner as the confirming authority. A renewal records a `grant.renew` audit row. At the host terminal, `pair [--label <name>] [--scope <s>]... [--ceiling <mode>] [--project <path>]... [--expires-days N]` mints a grant with `read` and `operate` by default and prints a `baton://local#...` URL whose fragment carries the secret; add absolute `--project` roots to restrict the grant, or omit them to allow every project; pass `--scope read --scope approve` to list and answer approval or question requests, because passing any `--scope` replaces the defaults; the ceiling is `default` unless you pass `--ceiling plan`, `default`, or `acceptEdits`, and bypass is never grantable; a submit, a status read, a message read, or another interaction outside the project allowlist answers `not_permitted`, and `baton grant list --json` shows the stored roots; `renew <id> [--days N]` extends one live grant there. `baton attach --url <url> [--json]` uses that URL to read the host scope, thread count, and running turn count over the socket without starting another engine, and `--threads` lists the host's threads with their provider, working directory, and running turn count under the same allowlist. Add `--thread <id>` for that thread's status, `--messages` to page its stored messages from a resume cursor, `--follow` to poll until it is idle, or `--submit <text>` to start a turn on that thread. `--retry <turn>` resends the stored prompt of one failed or unverified turn through the host engine and refuses while the thread has open work, queued messages, or a native session that covers a later turn. The host starts or reuses one engine for the thread's project directory. A project directory that is missing or not a directory answers `wrong_project`. `--idempotency-key <key>` reuses a retry key, and attach makes a fresh one when the flag is absent. A repeat with the same key returns the stored result with `replayed` set and starts no second turn, and a stored result is replayed for seven days. A raw socket submit must send `args.idempotency_key` as a non-empty string of at most 128 characters. `baton attach --url <url> --approvals [--thread <id>] [--json]` lists pending approvals, and `--respond <request> --choice <choice> [--idempotency-key <key>] [--json]` answers one with the `approve` scope and writes an `approval.decide` row named by the grant. `--queue` lists one thread's durable queued follow-ups with a stable id for each; `--delete-queue <queue-id>` removes exactly that row with the `operate` scope, writes a `queue.delete` row in the same transaction, and returns the stored success on an idempotency-key retry. The read scope can list the queue but cannot delete from it. `--questions` lists pending question requests; `--answer <request> --answers '<json>'` answers one, with a JSON object mapping prompt ids to a string or array of strings, and `@file` reads the JSON from a file. A question answer writes a `question.answer` row named by the grant and records only option labels and counts, never custom text. The local socket and attach require macOS or Linux; Windows uses `--stdio`. On stop it stops its provider children, cancels the work it owns with the `host shut down` reason, reports any worktrees it leaves in place, settles work owned by processes that already stopped, and releases the claim. While that claim is live, CLI clients exit 4 with the owner and takeover hint; `baton mcp` starts read-only and names the live host in its initialize instructions; the TUI opens read-only with the same line. `baton host takeover --pid <pid>` asks for confirmation, replaces the claim, stops provider children recorded under the old host, settles open work, and releases the store for a new host.
- `/skills` lists skills from the Claude and Codex skill directories. Enter inserts `$name`; a Claude thread rewrites the final payload to `/name`.
- `/memory` lists Claude user, project, local, and rule files, Codex user and project instructions, and the auto-memory index and topics. Enter opens or creates a file in `VISUAL` or `EDITOR`. Auto-memory edits the user `autoMemoryEnabled` setting. The governed-memory CLI is `baton memories`; the `$memories` prompt token still expands governed notes.

## Verify every harness

From a source checkout, build Baton and run the harness matrix probe. It probes every advertised harness, records account limits as `blocked`, and checks Cursor's capability. With `--include-claude` it also runs a live Claude turn; by default it skips that turn:

```sh
cargo build --locked
uv run --no-project python .agents/skills/verify-baton/scripts/harness_matrix_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe needs an API key in the variable named by `--key-env`, and Python 3.10 or newer. `uv run --no-project python` supplies Python; a bare `python3` on macOS 3.9 exits with a version message. Add `--include-claude` only when you approve a live Claude subscription turn.

## Troubleshooting

- `baton doctor` names a missing harness binary and the next step. Install the CLI or put it on `PATH`.
- `/auth` says `missing <VARIABLE>`. Run `/auth <provider> api` and choose a source to store a credential, or set that variable in the environment or `config.json`; Claude and Codex settings also work.
- `/auth` says `cannot read config`. Fix `~/.baton/config.json`; the picker did not overwrite it.
- Cursor rejects a custom endpoint. Remove the cursor `apiBaseUrl` and use `cursor-agent login`.
- A turn fails auth after the banner looks ready. The harness can still reject an unentitled model or expired login. Run the provider's login command again.
- `/worktree` refuses a dirty checkout. Commit or stash first, or use `/fork` to stay in the current checkout.
- A run stays `running` after its process stopped. `baton runs wait <run-id> [--timeout-seconds N]` polls the store read-only until the run leaves `running` and exits 1 on a timeout. `baton runs settle <run-id> --status failed` records a final status. `completed` is refused while a task or turn is open, and `--force` settles a run whose recorded owner still looks alive.

## Next

Return to the [README](README.md) for the command surface, or read [Install Baton](install.md) for upgrades and uninstall.
