# Store schema seal

## Sub-features

- A current-version store records one `schema_seal` row after the completeness probe passes: `seal_version` (`SCHEMA_VERSION`) and SQLite's `PRAGMA schema_version` cookie.
- Reopening a sealed store skips the completeness probe and the DDL repairs while the cookie matches.
- Any DDL from another writer bumps the cookie; the next open probes, repairs a dropped column, and reseals at the new cookie.
- A store at the previous schema version migrates once, seals, and refuses an older binary with `schema_too_new`.
- The TUI opens the migrated store, renders `/status`, and exits cleanly on `/quit`.

## How to get to it (user POV)

Run any Baton command (`baton doctor`, the TUI) against an existing store. The first open after an upgrade migrates and seals the store; later opens take the sealed fast path.

## Driving it with the PTY/CLI harness

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/store_schema_seal_probe.py \
  --binary target/debug/baton \
  --previous-binary /path/to/previous/baton \
  --evidence-dir local_docs/verification/evidence
```

`--previous-binary` is optional. When given, the probe first creates a schema-41 store with it and requires the previous release to refuse the upgraded store with `schema_too_new`. The probe writes `summary.json` under `--evidence-dir/store-schema-seal-<stamp>` and prints one JSON summary; exit 0 requires every check.

## Gotchas

- The probe runs `ALTER TABLE turns DROP COLUMN profile` with Python sqlite3 to bump the schema cookie; the repair happens on the next `baton doctor --json`.
- The TUI check waits 5 seconds after the composer appears. A 3-second warmup lost `/status` on a busy host.
