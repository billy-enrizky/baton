# Remote LAN pairing

## Sub-features
- `baton serve` owns an opt-in LAN HTTP bridge (`src/remote.rs`). It is off by default, restores its saved on/off state at host startup, and binds a TCP listener on `0.0.0.0:7788` by default, falling back to an ephemeral port when the requested port is taken.
- Host commands: `remote-status` (read), `remote-devices` (read), `remote-enable` (settings), `remote-disable` (settings), `remote-pair-code` (settings), `remote-revoke` (settings). `remote-enable` accepts `bind` and `port` (`0` picks a free port); every status payload returns `{ enabled, bind, port, urls, host, version, protocol, commit, codeExpiresAt, pairingUrl, code, devices }` and never returns a secret.
- `remote-enable` and `remote-pair-code` mint one 8-character lookalike-free pairing code with a five-minute TTL. Only the SHA-256 of the pending code is stored in memory. The pairing URL is `baton://connect?url=<percent-encoded endpoint>&code=<CODE>`.
- HTTP routes on the bound port: `GET /v1/ping` (no auth, names `baton`, protocol 1), `POST /v1/pair` with `{ code, device }`, `POST /v1/rpc` with the newline-JSON protocol envelope and an `Authorization: Bearer <grantId>:<secret>` header, `GET /v1/events?after=<cursor>&thread=<id>&timeout_ms=<n>` long-poll (25 second cap).
- Pairing is one time only: the pending code is consumed while holding the state lock before the grant is minted, a wrong code leaves the pending code usable, an expired code is refused, a disabled bridge mints no code, and five wrong attempts per ten minutes per peer IP are rate limited.
- A paired phone receives a grant scoped `read`, `operate`, and `approve` with label `mobile: <device>` and long expiry. A `remote.pair` audit row records the grant id, device, scopes, and expiry; `remote-revoke` writes a `remote.revoke` row.
- The bridge refuses local-only commands over `/v1/rpc`: `native-bootstrap`, `grant-revoke`, `remote-enable`, `remote-disable`, `remote-pair-code`, and `remote-revoke` return `403 not_permitted`.
- Body and response caps are 1 MiB, headers 64 KiB, 32 concurrent connections, and a straight-line-only JSON body reader.
- TUI: `/remote pair` turns remote access on and shows the code plus pairing link, `/remote status` lists the paired phones, `/remote off` turns it off, and `/remote revoke <id>` revokes one phone with a prefix or full id. The TUI reaches the local host through `crate::remote::local_host_rpc`, which caches one private local-control grant under `BATON_HOME/remote-tui/credentials.json` and bootstraps it with `native-bootstrap` when missing or refused.

## How to get to it (user POV)
```sh
baton serve
# in the host terminal: pair --label phone --scope read --scope operate --scope settings
# in the TUI:
/remote pair
/remote status
/remote revoke <id prefix>
/remote off
```
Or from a client with the settings scope, send `remote-enable` with `{"bind": "127.0.0.1", "port": 0}` over the host socket, scan the returned `pairing_url` from the phone, then call `POST /v1/pair` with the code.

## Driving it with the PTY/CLI harness
```sh
.agents/skills/verify-baton/scripts/remote_pair_probe.py --binary target/debug/baton
```
The probe starts a real `baton serve` with a temporary `BATON_HOME`, enables remote access on loopback port 0, and proves over TCP: ping names baton, a wrong code is refused, the real code pairs, reusing the code is refused, the paired phone reads `status`, a local-only command returns 403, `/v1/events` answers, the phone lists and reads a host thread, the device list names the phone, revoke removes it, the next phone request is refused as revoked, both audit rows exist, disable persists, and a disabled bridge mints no code.

## Proof
- `remote::tests::ping_pair_rpc_and_events_work_over_http`, `remote::tests::pairing_codes_use_the_lookalike_free_alphabet`, `remote::tests::pairing_payload_percent_encodes_the_endpoint`, `remote::tests::lan_addresses_are_private_first_and_deduplicated`, `remote::tests::pairing_is_rate_limited_and_expiry_is_reported`, `remote::tests::an_expired_pairing_code_is_refused`, `remote::tests::disable_stops_the_listener_and_persists_off`
- `serve::tests::remote_commands_require_scopes_and_revoke_audits`
- `tui::tests::remote_host_events_describe_pairing_devices_and_errors`, `tui::tests::remote_command_accepts_pair_status_off_and_revoke_arguments`
- `audit::tests::every_action_maps_to_its_scope`
- `remote_pair_probe.py`
- The `remote-pair-state-machine` gate under `local_docs/verification/remote-pair-state-machine/` (10 mutants: keep pending code, allow expired pair, wrong code consumes, settings scope, ignore revoke, disabled counts as bad code, ignore rate limit, store plaintext, expiry keeps code, disable keeps pending)

## Gotchas
- The LAN bridge does not use TLS. Plain HTTP is for a private LAN or a user-managed VPN; the UI copy says so.
- `remote-enable` with `bind: "0.0.0.0"` publishes every discovered LAN IPv4 in `urls` and `pairing_url` uses the first one. Use `bind: "127.0.0.1"` for probes.
- The pairing code is only in the URL and the `code` field; status and device payloads never echo a secret.
- `/remote pair` needs a live `baton serve` host. Without one the TUI notice names the socket and `baton serve`.
- On Windows the TUI local-host RPC uses the named pipe through a tokio runtime; the LAN bridge listener is a normal `TcpListener` on both Unix and Windows.
