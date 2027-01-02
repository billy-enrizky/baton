#!/usr/bin/env python3
"""Prove the LAN remote bridge pairs a device over TCP and revokes it.

The probe runs a real `baton serve` host with a temporary `BATON_HOME`,
turns remote access on over the local socket, then talks HTTP to the bound
loopback port: ping, wrong code, pair, one-time code reuse, authenticated
RPC, blocked local commands, events long-poll, device list, revoke, and the
refused request after revoke.
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import select
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import parse_qs, urlparse

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import binary_identity, unique_suffix  # noqa: E402


def read_line(stream, timeout: float) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([stream], [], [], max(0.0, deadline - time.time()))
        if not ready:
            return None
        line = stream.readline()
        if not line:
            return None
        return line.rstrip("\n")
    return None


def wait_for_host(process: subprocess.Popen[str], timeout: float) -> list[str]:
    assert process.stderr is not None
    lines: list[str] = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stderr, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        lines.append(line)
        if "host ready" in line:
            return lines
    raise RuntimeError("host did not become ready: " + "\n".join(lines))


def wait_for_url(process: subprocess.Popen[str], timeout: float) -> str:
    assert process.stdout is not None
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stdout, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        if line.startswith("baton://local#"):
            return line
    raise RuntimeError("pair printed no URL")


def socket_request(
    home: Path,
    grant_id: str,
    secret: str,
    request_id: int,
    command: str,
    args: dict,
    timeout: float = 20.0,
) -> dict:
    body = json.dumps(
        {
            "v": 1,
            "kind": "request",
            "id": request_id,
            "command": command,
            "grant_id": grant_id,
            "secret": secret,
            "args": args,
        }
    ) + "\n"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(timeout)
        client.connect(str(home / "serve.sock"))
        client.sendall(body.encode())
        response = bytearray()
        while not response.endswith(b"\n"):
            chunk = client.recv(65536)
            if not chunk:
                break
            response.extend(chunk)
    assert response, f"{command} returned no response"
    return json.loads(response.decode())


def http_json(
    port: int,
    method: str,
    path: str,
    headers: dict[str, str] | None = None,
    body: dict | None = None,
    timeout: float = 15.0,
) -> tuple[int, dict]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        payload = json.dumps(body) if body is not None else None
        request_headers = dict(headers or {})
        if payload is not None:
            request_headers["Content-Type"] = "application/json"
        connection.request(method, path, body=payload, headers=request_headers)
        response = connection.getresponse()
        data = response.read()
        try:
            parsed = json.loads(data.decode() or "null")
        except json.JSONDecodeError:
            parsed = {"raw": data.decode("utf-8", "replace")}
        return response.status, parsed
    finally:
        connection.close()


def audit_actions(home: Path) -> list[str]:
    connection = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return [
            row[0]
            for row in connection.execute(
                "SELECT action FROM audit_events WHERE action IN ('remote.pair', 'remote.revoke')"
            )
        ]
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-remote-pair-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"remote-pair-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("remote pair probe\n")

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["NO_COLOR"] = "1"
    for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CODEX_API_KEY"):
        env.pop(key, None)

    checks: dict[str, object] = {}
    summary: dict[str, object] = {
        "binary": binary_identity(binary),
        "checks": checks,
        "passed": False,
    }
    proc: subprocess.Popen[str] | None = None
    started = time.time()
    try:
        proc = subprocess.Popen(
            [str(binary), "serve"],
            cwd=str(repo),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert proc.stdin is not None
        wait_for_host(proc, args.timeout)
        proc.stdin.write(
            "pair --label remote-pair-probe --scope read --scope operate --scope settings\n"
        )
        proc.stdin.flush()
        url = wait_for_url(proc, args.timeout)
        query = parse_qs(urlparse(url).fragment)
        grant_id = query["grant"][0]
        secret = query["secret"][0]
        summary["url_redacted"] = url.split("secret=", 1)[0] + "secret=<redacted>"

        status = socket_request(home, grant_id, secret, 1, "remote-status", {})
        checks["remote starts off"] = (
            status.get("ok") is True and status["result"]["enabled"] is False
        )

        enabled = socket_request(
            home,
            grant_id,
            secret,
            2,
            "remote-enable",
            {"bind": "127.0.0.1", "port": 0},
        )
        checks["remote enables over the socket"] = (
            enabled.get("ok") is True
            and isinstance(enabled["result"].get("port"), int)
            and enabled["result"]["port"] > 0
        )
        if not checks["remote enables over the socket"]:
            raise RuntimeError(f"remote-enable failed: {enabled}")
        port = enabled["result"]["port"]
        code = enabled["result"]["code"]
        pairing_url = enabled["result"]["pairing_url"]
        parsed = urlparse(pairing_url)
        pairing_query = parse_qs(parsed.query)
        endpoint = pairing_query["url"][0]
        payload_code = pairing_query["code"][0]
        checks["pairing payload carries the loopback endpoint and code"] = (
            parsed.scheme == "baton"
            and parsed.netloc == "connect"
            and endpoint == f"http://127.0.0.1:{port}"
            and payload_code == code
            and len(code) == 8
        )

        ping_status, ping = http_json(port, "GET", "/v1/ping")
        checks["ping answers as baton"] = (
            ping_status == 200
            and ping.get("app") == "baton"
            and ping.get("protocol") == 1
            and ping.get("paired") is False
        )

        wrong_status, wrong = http_json(
            port, "POST", "/v1/pair", body={"code": "22222222", "device": "Wrong Phone"}
        )
        checks["a wrong code is refused"] = (
            wrong_status == 401 and wrong.get("error", {}).get("code") == "bad_code"
        )

        pair_status, paired = http_json(
            port, "POST", "/v1/pair", body={"code": code, "device": "Probe Phone"}
        )
        checks["the one-time code pairs a phone"] = (
            pair_status == 200
            and paired.get("ok") is True
            and bool(paired.get("grantId"))
            and bool(paired.get("secret"))
        )
        if not checks["the one-time code pairs a phone"]:
            raise RuntimeError(f"pair failed: {paired}")
        phone_grant = paired["grantId"]
        phone_secret = paired["secret"]
        bearer = {"Authorization": f"Bearer {phone_grant}:{phone_secret}"}

        reused_status, reused = http_json(
            port, "POST", "/v1/pair", body={"code": code, "device": "Second Phone"}
        )
        checks["the code pairs once"] = (
            reused_status == 401 and reused.get("error", {}).get("code") == "bad_code"
        )

        rpc_status, rpc = http_json(
            port,
            "POST",
            "/v1/rpc",
            headers=bearer,
            body={"v": 1, "id": 10, "command": "status", "args": {}},
        )
        checks["the paired phone reads status"] = (
            rpc_status == 200 and rpc.get("ok") is True
        )

        blocked_status, blocked = http_json(
            port,
            "POST",
            "/v1/rpc",
            headers=bearer,
            body={"v": 1, "id": 11, "command": "remote-disable", "args": {}},
        )
        checks["the phone cannot run a local-only command"] = (
            blocked_status == 403
            and blocked.get("error", {}).get("code") == "not_permitted"
        )

        events_status, events = http_json(
            port, "GET", "/v1/events?timeout_ms=0", headers=bearer
        )
        checks["the phone long-polls events"] = (
            events_status == 200
            and events.get("ok") is True
            and events.get("changed") is True
        )

        created = socket_request(
            home,
            grant_id,
            secret,
            3,
            "thread-create",
            {
                "cwd": str(repo),
                "provider": "claude",
                "model": "fake-model",
                "permission_mode": "default",
                "title": "remote pair probe",
            },
        )
        checks["the host creates a thread"] = created.get("ok") is True
        if not checks["the host creates a thread"]:
            raise RuntimeError(f"thread-create failed: {created}")
        thread_id = created["result"]["thread"]["id"]

        listed_status, listed = http_json(
            port,
            "POST",
            "/v1/rpc",
            headers=bearer,
            body={"v": 1, "id": 12, "command": "threads", "args": {}},
        )
        thread_ids = [
            row.get("id") for row in listed.get("result", {}).get("threads", [])
        ]
        checks["the phone lists the host thread"] = (
            listed_status == 200
            and listed.get("ok") is True
            and thread_id in thread_ids
        )

        messages_status, messages = http_json(
            port,
            "POST",
            "/v1/rpc",
            headers=bearer,
            body={
                "v": 1,
                "id": 13,
                "command": "messages",
                "args": {"thread": thread_id},
            },
        )
        checks["the phone reads the thread transcript"] = (
            messages_status == 200 and messages.get("ok") is True
        )

        devices = socket_request(home, grant_id, secret, 4, "remote-devices", {})
        device_names = [
            row.get("device") for row in devices.get("result", {}).get("devices", [])
        ]
        checks["the device list names the paired phone"] = device_names == ["Probe Phone"]

        revoked = socket_request(
            home,
            grant_id,
            secret,
            5,
            "remote-revoke",
            {"id": phone_grant[:8]},
        )
        checks["revoke removes the phone"] = (
            revoked.get("ok") is True
            and revoked["result"].get("revoked") is True
            and revoked["result"].get("devices") == []
        )

        after_status, after = http_json(
            port,
            "POST",
            "/v1/rpc",
            headers=bearer,
            body={"v": 1, "id": 14, "command": "status", "args": {}},
        )
        checks["a revoked phone is refused"] = (
            after_status == 401 and after.get("error", {}).get("code") == "revoked"
        )

        actions = audit_actions(home)
        checks["pairing and revoke are audited"] = (
            actions.count("remote.pair") == 1 and actions.count("remote.revoke") == 1
        )

        disabled = socket_request(home, grant_id, secret, 6, "remote-disable", {})
        checks["remote disables over the socket"] = (
            disabled.get("ok") is True and disabled["result"]["enabled"] is False
        )
        off_code = socket_request(home, grant_id, secret, 7, "remote-pair-code", {})
        checks["a disabled bridge mints no code"] = (
            off_code.get("ok") is False
            and off_code.get("error", {}).get("code") == "remote_off"
        )

        summary["port"] = port
        summary["elapsed_ms"] = round((time.time() - started) * 1000)
        summary["passed"] = all(bool(value) for value in checks.values())
    except Exception as error:  # noqa: BLE001
        summary["error"] = str(error)
        summary["passed"] = False
    finally:
        if proc is not None:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
            summary["host_returncode"] = proc.returncode
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                try:
                    if stream is not None:
                        stream.close()
                except OSError:
                    pass
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "remote-pair-latest.path").write_text(str(evidence))
        shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(summary, indent=2))
    return 0 if summary.get("passed") is True else 1


if __name__ == "__main__":
    sys.exit(main())
