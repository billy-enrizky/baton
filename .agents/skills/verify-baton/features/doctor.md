# Doctor

## Sub-features
- Provider executable readiness
- Effective model, provider profile, auth mode, and permission mode
- Harness config file presence
- Database path, size, and thread count
- Tracked provider process health
- Host memory and disk availability with elevated or severe levels, plus the one-minute load per CPU (on macOS, available memory counts Pages free, Pages purgeable, and File-backed pages from `vm_stat`)
- Warnings for an unusable default provider or broken tracked process

## How to get to it (user POV)
Run `baton doctor` or `baton doctor --json`.

## Driving it with the PTY/CLI harness
```sh
tmp=$(mktemp -d)
BATON_HOME="$tmp" target/debug/baton doctor --json > /tmp/baton-doctor.json
jq -e '.schema_version == 1 and (.providers | length == 6) and (.db.thread_count == 0)' /tmp/baton-doctor.json
jq -e '.resources.memory_level == "none" or .resources.memory_level == "elevated" or .resources.memory_level == "severe"' /tmp/baton-doctor.json
BATON_HOME="$tmp" target/debug/baton ps --json | jq -e '.processes == []'
```

## Gotchas
- Provider readiness still reads the real harness config and PATH. Only `BATON_HOME` and the database are isolated.
- Optional missing providers are shown as `installed: false`; they are not warnings unless the default provider is missing.
- A tracked process that is not alive is a warning, not a clean doctor report.
- `resources` is one lazy sample, not a stream. A field is null when the platform cannot read it; Windows reports memory, disk, and load as null in this slice. The memory level is a free-share threshold, not the upstream stall signal.
- `/status` prints the same host sample through `resources::status_line` as `resources: memory <available> free of <total> ...`, so the macOS `vm_stat` sum shows there too.
- On macOS, `parse_vm_stat` returns null when `Pages purgeable`, `File-backed pages`, the page size, or `Pages free` is absent, or when the page size is zero. The probe stubs `vm_stat` on PATH and checks `baton doctor --json` reports `(Pages free + Pages purgeable + File-backed pages) * page size`.
