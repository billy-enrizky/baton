# Keep awake

## Sub-features
- A running turn holds an OS idle-sleep inhibitor for its whole attempt and releases it on completion, failure, or cancellation.
- On macOS the guard starts `caffeinate -i`; on Linux it starts `systemd-inhibit --what=idle`; on Windows a dedicated thread sets `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` through `SetThreadExecutionState` and clears it on stop.
- `BATON_KEEP_AWAKE_COMMAND` names a different executable for the guard. An empty value disables it.
- The TUI keeps a second inhibitor while any thread reports a live background roster, including a thread that is not the open tab. The last empty roster, a failed or interrupted turn, or quitting Baton releases it.

## How to get to it (user POV)
Start any turn that takes longer than the machine's idle-sleep timeout. The guard starts with the turn and stops when the turn completes, fails, or is cancelled. With a background task still running after its turn, the machine stays awake until the roster empties.

## Driving it with the PTY harness
```sh
.agents/skills/verify-baton/scripts/keep_awake_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe sets `BATON_KEEP_AWAKE_COMMAND` to a script that logs `start <pid>` and `stop <pid>`, drives a fake Claude turn in the real TUI, and requires one start, a matching stop, and a gone process. A second run with an empty override must start no inhibitor. `background_task_probe.py` drives a fake Claude roster with a wait marked `needsUserAction` and requires the turn inhibitor, the second background inhibitor, and the release of both when the roster clears. `tests/windows_runtime.rs` proves the Windows hold on the Windows runner.

## Gotchas
- The guard lives in `src/keep_awake.rs` and is held by RAII, so the unit tests use the override seam rather than a real platform inhibitor.
- The background inhibitor follows every thread's roster, not just the visible tab. A failed receipt stays visible in the transcript but does not hold the machine awake.
- The probe runs a two second fake turn; a slow host may need a wider `--settle` window on `tui_probe.py`.
