# TUI status

## Sub-features
- Thread id and title
- Provider and model
- Effective permissions, the selected permission mode, and the provider default
- Goal lifecycle state and its elapsed clock: active, paused, blocked, limited, or complete
- Turn count and latest phase
- Queue count
- Adapter lifecycle states
- Host memory and disk availability with elevated or severe levels, and the one-minute load per CPU
- A compact status-bar badge (`!` elevated, `!!` severe) when memory or disk is short, sampled after the first draw and then every 30 seconds
- Cached rate-limit plan, primary and secondary window percentages, credits, and a `/limits` refresh hint

## How to get to it (user POV)
Start `baton` and type `/status`, or run the PTY helper with `--command /status`.

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/tui_probe.py \
  --binary target/debug/baton \
  --command /status \
  --expect "thread:" \
  --expect "permissions:" \
  --expect "resources:" \
  --expect "adapters:" \
  --expect "codex=" \
  --evidence-dir local_docs/verification/evidence
```

## Gotchas
- The notice wraps at the terminal width. Assert short substrings, not a whole line.
- A fresh temporary home has no history and no running turns, so the phase is `none`.
- Adapter states are live handles. A fresh TUI should show `unloaded` for adapters that have not run.
- `/status` reads the stored snapshot and never starts a provider read. The line says `cached; /limits refreshes`; run `/limits` for a live refresh and reset times.
- The resource line samples once when `/status` runs. It reports `unavailable` for a kind the platform cannot read and adds `(elevated)` or `(severe)` only when memory or disk is short.
- The status-bar badge is absent while both kinds are calm. It samples after the first draw so the first frame is never delayed, then at most once per 30 seconds; `/status` gives an immediate full read.
