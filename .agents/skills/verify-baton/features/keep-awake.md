# Keep awake

## Sub-features
- A running turn holds an OS idle-sleep inhibitor for its whole attempt and releases it on completion, failure, or cancellation.
- On macOS the guard starts `caffeinate -i`; on Linux it starts `systemd-inhibit --what=idle`; on Windows a dedicated thread sets `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` through `SetThreadExecutionState` and clears it on stop.
- `BATON_KEEP_AWAKE_COMMAND` names a different executable for the guard. An empty value disables it.
- The TUI keeps a second inhibitor while any thread reports a live background roster, including a thread that is not the open tab. The last empty roster, a failed or interrupted turn, or quitting Baton releases it.
- When an ACP turn settles at its hold grace with a running background roster, an idle background pump keeps reading terminal exits for that session: the last running task clears its row and releases the background inhibitor, a dead connection or a replaced runtime clears the roster the same way, another thread never inherits the roster, a terminal exit that lands in the pre-prompt drain still clears the task, and a burst of turn content cannot evict buffered session metadata. The next turn stops the pump and takes its own session's roster back.

## How to get to it (user POV)
Start any turn that takes longer than the machine's idle-sleep timeout. The guard starts with the turn and stops when the turn completes, fails, or is cancelled. With a background task still running after its turn, the machine stays awake until the roster empties.

## Driving it with the PTY harness
```sh
.agents/skills/verify-baton/scripts/keep_awake_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe sets `BATON_KEEP_AWAKE_COMMAND` to a script that logs `start <pid>` and `stop <pid>`, drives a fake Claude turn in the real TUI, and requires one start, a matching stop, and a gone process. A second run with an empty override must start no inhibitor. `background_task_probe.py` drives a fake Claude roster with a wait marked `needsUserAction` and requires the turn inhibitor, the second background inhibitor, and the release of both when the roster clears. `tests/windows_runtime.rs` proves the Windows hold on the Windows runner.

`acp_idle_background_probe.py` drives a fake Grok ACP server whose detached terminal exits after the hold grace settled the turn: it requires the row and the background inhibitor held at settle, the late exit clearing the row and releasing the inhibitor, and the next prompt replying (8/8 on the fixed build at `acp-idle-background-1798705444-67186`; installed 0.4.417 fails `row_cleared_after_exit` and `inhibitor_released_after_exit` at `acp-idle-background-1798699999-2596`).

## Gotchas
- The guard lives in `src/keep_awake.rs` and is held by RAII, so the unit tests use the override seam rather than a real platform inhibitor.
- The background inhibitor follows every thread's roster, not just the visible tab. A failed receipt stays visible in the transcript but does not hold the machine awake.
- The probe runs a two second fake turn; a slow host may need a wider `--settle` window on `tui_probe.py`.
