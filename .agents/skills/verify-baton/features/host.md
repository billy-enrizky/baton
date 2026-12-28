# Host lifecycle

## Sub-features
- `baton host start [--json]` spawns `baton serve` under `setsid`, redirects its output to `BATON_HOME/serve.log` at mode 0600, waits for the socket to accept, and prints the verified pid, process start, socket, and log.
- `baton host status [--json]` reads the host claim and checks the recorded process start. It exits 0 only when that exact process is alive; a stale claim prints `stale` and exits 1, and no claim prints `not running` and exits 1.
- `baton host stop [--json]` signals only the pid whose process start matches the claim, then waits up to 10 seconds for the claim and socket to clear. A stale claim is refused rather than guessed.
- A detached host keeps the schedule loop running after the terminal closes. A due schedule advances in the store with no TUI and no host terminal.
- `baton host takeover --pid <pid>` remains the confirmed replacement path for a live host.
- `baton native-host` pings a live host on connect. A host from a different build, or one that predates the build handshake, is stopped by claim pid and replaced by the helper's own build when autostart is allowed; a current host, an unanswered ping, or a host that does not stop keeps the existing stream.

## How to get to it (user POV)
```sh
baton host start
baton host status --json
baton host stop --json
```
`baton serve` remains the foreground form. `--stdio` remains the Windows form; `host start` and `host stop` refuse on Windows with a clear message.

## Proof
```sh
cargo test --locked --test host
```
`host_start_status_and_stop_manage_the_detached_process` starts a host, checks status and a refused second start, stops it, and requires the socket to disappear. `a_detached_host_advances_a_due_schedule_without_a_tui` seeds a due schedule for a missing thread, starts the host, and waits for `next_run_at` to advance.

The host claim, takeover, serve lifecycle, serve shutdown, and schedule claim gates also pass.

## Gotchas
- The detached child is started with `setsid` and `stdin` null. The host keeps serving with no host terminal commands; pairing still needs a foreground host terminal.
- Stop uses the claim's pid and process start. Never stop a process by name, path, or pattern.
- The host log is appended at mode 0600. Read the last lines when start fails before the socket is ready.
