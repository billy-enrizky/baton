#!/usr/bin/env python3
"""Prove the MCP HTTP token registry selects a scope per token and revokes on reload."""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

READ_TOKEN = "read-token-0000000000000000000000000000"
OPERATE_TOKEN = "operate-token-000000000000000000000000000"


def digest(token: str) -> str:
    return hashlib.sha256(token.encode()).hexdigest()


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def write_registry(path: Path, tokens: list[dict]) -> None:
    path.write_text(json.dumps({"tokens": tokens}))
    path.chmod(0o600)


def request(port: int, method: str, path: str, token: str | None, body=None, session=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    if session:
        headers["mcp-session-id"] = session
    payload = None if body is None else json.dumps(body)
    connection.request(method, path, body=payload, headers=headers)
    response = connection.getresponse()
    data = response.read()
    connection.close()
    parsed = json.loads(data) if data else {}
    return response.status, response.getheader("Mcp-Session-Id"), response.getheader("WWW-Authenticate"), parsed


def initialize(port: int, token: str):
    status, session, _, body = request(
        port,
        "POST",
        "/mcp",
        token,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2024-11-05", "capabilities": {}},
        },
    )
    return status, session, body


def tool_names(port: int, token: str, session: str) -> list[str]:
    status, _, _, body = request(
        port,
        "POST",
        "/mcp",
        token,
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        session,
    )
    assert status == 200, status
    return [tool["name"] for tool in body["result"]["tools"]]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-mcp-registry-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    registry = root / "tokens.json"
    write_registry(
        registry,
        [
            {"label": "dashboard", "sha256": digest(READ_TOKEN), "scope": "read"},
            {"label": "agent", "sha256": digest(OPERATE_TOKEN), "scope": "operate"},
        ],
    )
    port = free_port()
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    process = subprocess.Popen(
        [str(binary), "mcp", "--http", f"127.0.0.1:{port}", "--token-registry", str(registry)],
        cwd=project,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    evidence = Path(args.evidence_dir) / f"mcp-token-registry-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    try:
        deadline = time.time() + args.timeout
        healthy = False
        while time.time() < deadline:
            try:
                status, _, _, _ = request(port, "GET", "/health", None)
                healthy = status == 200
                if healthy:
                    break
            except OSError:
                pass
            time.sleep(0.1)
        checks.append(("server healthy", healthy))
        assert healthy, "server did not start"

        status, session, _ = initialize(port, READ_TOKEN)
        checks.append(("read token sets a session", status == 200 and bool(session)))
        names = tool_names(port, READ_TOKEN, session)
        checks.append(("read token lists inspection tools", "baton_threads" in names))
        checks.append(("read token hides fork", "baton_fork" not in names))
        status, _, _, body = request(
            port,
            "POST",
            "/mcp",
            READ_TOKEN,
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "baton_fork", "arguments": {"thread": "x"}},
            },
            session,
        )
        checks.append(
            ("read token refuses fork", body.get("error", {}).get("code") == -32003)
        )

        status, operate_session, _ = initialize(port, OPERATE_TOKEN)
        checks.append(("operate token sets a session", status == 200 and bool(operate_session)))
        names = tool_names(port, OPERATE_TOKEN, operate_session)
        checks.append(("operate token lists fork", "baton_fork" in names))
        checks.append(
            ("operate token hides settle", "baton_orchestration_settle" not in names)
        )
        status, _, _, body = request(
            port,
            "POST",
            "/mcp",
            OPERATE_TOKEN,
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "baton_fork", "arguments": {"thread": "missing"}},
            },
            operate_session,
        )
        checks.append(("operate token reaches fork", status == 200 and "error" not in body))

        status, _, authenticate, _ = request(
            port,
            "POST",
            "/mcp",
            "unknown-token-000000000000000000000",
            {"jsonrpc": "2.0", "id": 5, "method": "initialize", "params": {}},
        )
        checks.append(("unknown token is 401", status == 401))
        checks.append(
            ("challenge names bearer", (authenticate or "").lower().startswith("bearer"))
        )

        write_registry(
            registry,
            [{"label": "dashboard", "sha256": digest(READ_TOKEN), "scope": "read"}],
        )
        os.kill(process.pid, signal.SIGHUP)
        time.sleep(0.8)
        status, _, _ = initialize(port, OPERATE_TOKEN)
        checks.append(("reload revokes the removed token", status == 401))
        status, session, _ = initialize(port, READ_TOKEN)
        checks.append(("reload keeps the remaining token", status == 200 and bool(session)))
    finally:
        process.terminate()
        try:
            stdout, stderr = process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
        (evidence / "server.log").write_text(f"{stdout}\n{stderr}\n")

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": str(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    (Path(args.evidence_dir) / "mcp-token-registry-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
