#!/usr/bin/env python3
"""Prove HTTP MCP scopes hide and refuse tools outside their scope."""

import argparse
import http.client
import json
import os
import pathlib
import shutil
import socket
import subprocess
import tempfile
import time


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def run_scope(binary: str, scope: str, present: list[str], absent: list[str], refused: dict | None) -> dict:
    root = pathlib.Path(tempfile.mkdtemp(prefix=f"baton-scope-{scope}-"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir()
    repo.mkdir()
    token_value = "a" * 64
    token = home / "token"
    token.write_text(token_value)
    os.chmod(token, 0o600)
    port = free_port()
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    process = subprocess.Popen(
        [
            binary,
            "mcp",
            "--http",
            f"127.0.0.1:{port}",
            "--token-file",
            str(token),
            "--scope",
            scope,
        ],
        cwd=repo,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        deadline = time.time() + 10
        while time.time() < deadline:
            if process.poll() is not None:
                raise RuntimeError(
                    f"the HTTP server exited {process.returncode}: {process.stderr.read()}"
                )
            try:
                with socket.create_connection(("127.0.0.1", port), 0.2):
                    break
            except OSError:
                time.sleep(0.05)
        else:
            raise RuntimeError("the HTTP server did not listen")

        def post(body: dict, session: str | None = None) -> tuple[int, str | None, dict]:
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            headers = {
                "Authorization": f"Bearer {token_value}",
                "Content-Type": "application/json",
            }
            if session:
                headers["Mcp-Session-Id"] = session
            connection.request("POST", "/mcp", body=json.dumps(body), headers=headers)
            response = connection.getresponse()
            data = response.read()
            sid = response.getheader("Mcp-Session-Id")
            connection.close()
            return response.status, sid, json.loads(data)

        status, session, _ = post(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"},
            }
        )
        assert status == 200 and session, (status, session)
        status, _, listed = post({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, session)
        names = [tool["name"] for tool in listed["result"]["tools"]]
        for name in present:
            assert name in names, (scope, name, names)
        for name in absent:
            assert name not in names, (scope, name, names)
        refused_error = None
        if refused:
            status, _, value = post(
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": refused,
                },
                session,
            )
            assert status == 200, status
            refused_error = value.get("error")
            assert refused_error and refused_error.get("code") == -32003, value
        return {
            "scope": scope,
            "tool_count": len(names),
            "present": present,
            "absent": absent,
            "refused": refused_error,
        }
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = str(pathlib.Path(args.binary).resolve())
    if not pathlib.Path(binary).is_file():
        print(f"missing binary: {binary}", file=os.sys.stderr)
        return 2
    evidence = pathlib.Path(args.evidence_dir) / f"mcp-scope-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        read = run_scope(
            binary,
            "read",
            ["baton_status", "baton_orchestration_wait"],
            ["baton_fork", "baton_send", "baton_orchestration_settle"],
            {"name": "baton_send", "arguments": {"thread": "x", "text": "y"}},
        )
        assert "read scope refuses baton_send" in json.dumps(read["refused"])
        operate = run_scope(
            binary,
            "operate",
            ["baton_status", "baton_fork", "baton_send"],
            ["baton_orchestration_settle"],
            {"name": "baton_orchestration_settle", "arguments": {"run": "x", "status": "cancelled"}},
        )
        assert "operate scope refuses" in json.dumps(operate["refused"])
        result = {"passed": True, "read": read, "operate": operate, "evidence": str(evidence)}
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error), "evidence": str(evidence)}
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
