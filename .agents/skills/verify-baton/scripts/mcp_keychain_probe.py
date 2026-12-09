#!/usr/bin/env python3
"""Prove baton mcp reads its HTTP bearer token from the OS keychain seam."""

from __future__ import annotations

import argparse
import http.client
import json
import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

TOKEN = "k" * 64
ACCOUNT = "baton-mcp-probe"


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def initialize(port: int, token: str) -> tuple[int, dict]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    body = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"},
        }
    ).encode()
    connection.request(
        "POST",
        "/mcp",
        body,
        {"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
    )
    response = connection.getresponse()
    data = json.loads(response.read() or b"{}")
    headers = {name.lower(): value for name, value in response.getheaders()}
    connection.close()
    return response.status, {"body": data, "headers": headers}


def run(binary: str, evidence: Path) -> dict:
    home = tempfile.mkdtemp(prefix="baton-mcp-keychain-home-")
    cwd = tempfile.mkdtemp(prefix="baton-mcp-keychain-cwd-")
    fake = Path(home) / "security"
    fake.write_text(
        "#!/bin/sh\n"
        "acct=''\n"
        "while [ $# -gt 0 ]; do\n"
        "  case \"$1\" in\n"
        "    -a) acct=\"$2\"; shift 2 ;;\n"
        "    *) shift ;;\n"
        "  esac\n"
        "done\n"
        "if [ \"$acct\" = \"" + ACCOUNT + "\" ]; then\n"
        "  printf '%s' \"" + TOKEN + "\"\n"
        "  exit 0\n"
        "fi\n"
        "exit 44\n"
    )
    fake.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = home
    env["BATON_KEYCHAIN_COMMAND"] = str(fake)
    env["BATON_KEYCHAIN_KIND"] = "security"
    try:
        seed = subprocess.run(
            [binary, "-C", cwd, "new", "keychain seed"],
            env=env,
            capture_output=True,
            text=True,
        )
        if seed.returncode != 0:
            raise RuntimeError("baton new failed: " + (seed.stderr.strip() or seed.stdout.strip()))
        port = free_port()
        process = subprocess.Popen(
            [
                binary,
                "mcp",
                "--http",
                f"127.0.0.1:{port}",
                "--token-keychain",
                ACCOUNT,
            ],
            cwd=cwd,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        health = None
        try:
            deadline = time.time() + 10
            while True:
                try:
                    connection = http.client.HTTPConnection(
                        "127.0.0.1", port, timeout=1
                    )
                    connection.request("GET", "/health")
                    response = connection.getresponse()
                    health = (response.status, json.loads(response.read()))
                    connection.close()
                    break
                except (OSError, ValueError):
                    if time.time() >= deadline:
                        raise RuntimeError("HTTP server did not become ready")
                    time.sleep(0.05)
            accepted_status, accepted = initialize(port, TOKEN)
            rejected_status, rejected = initialize(port, "w" * 64)
            result = {
                "health": health,
                "accepted_status": accepted_status,
                "session_present": bool(accepted["headers"].get("mcp-session-id")),
                "protocol_version": accepted["body"].get("result", {}).get("protocolVersion"),
                "rejected_status": rejected_status,
                "rejected_error": rejected["body"].get("error", {}).get("message"),
            }
            passed = (
                health[0] == 200
                and accepted_status == 200
                and result["session_present"]
                and result["protocol_version"] == "2025-06-18"
                and rejected_status == 401
                and result["rejected_error"] == "unauthorized"
            )
        finally:
            process.send_signal(signal.SIGINT)
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=10)
            result["server_exit"] = process.returncode
            result["server_stderr"] = process.stderr.read()[-400:]
            passed = passed and process.returncode == 0
        result["passed"] = passed
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        return result
    finally:
        import shutil

        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(cwd, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".local/bin/baton"))
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    evidence = Path(args.evidence_dir) / f"mcp-keychain-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    result = run(str(Path(args.binary).resolve()), evidence)
    print(json.dumps(result, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
