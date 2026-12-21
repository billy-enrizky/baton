#!/usr/bin/env python3
"""Prove the trust scope over a live host socket.

A real host runs with a socket. The probe pairs a trust grant and a default
grant, asks the host to trust a project through `baton attach --trust`, and
reads back the trust row and the project.trust audit row from the store. The
default grant must be refused with not_permitted by --trust, then queue a
pending request for a second project through --request-trust without writing
a trust row; a repeat returns the same pending row.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import select
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402


def wait_for_host(process: subprocess.Popen[str], timeout: float) -> str:
    deadline = time.time() + timeout
    assert process.stderr is not None
    while time.time() < deadline:
        ready, _, _ = select.select([process.stderr], [], [], 0.2)
        if ready:
            line = process.stderr.readline()
            if not line:
                break
            if "host ready" in line:
                return line.strip()
        if process.poll() is not None:
            break
    raise RuntimeError("host did not become ready")


def pair(process: subprocess.Popen[str], line: str, timeout: float) -> str:
    assert process.stdin is not None and process.stdout is not None
    process.stdin.write(line + "\n")
    process.stdin.flush()
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([process.stdout], [], [], 0.2)
        if ready:
            out = process.stdout.readline()
            if out.startswith("baton://local#"):
                return out.strip()
    raise RuntimeError("pair did not print a URL")


def read_store(home: str, query: str, params: tuple) -> list[tuple]:
    path = Path(home) / "baton.sqlite"
    connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        return list(connection.execute(query, params))
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    home = tempfile.mkdtemp(prefix="baton-socket-trust-home-")
    project = tempfile.mkdtemp(prefix="baton-socket-trust-project-")
    project = str(Path(project).resolve())
    config = Path(project) / "baton.json"
    config.write_text('{"worktree":{"setup":["echo trusted"]}}\n')
    digest = hashlib.sha256(config.read_bytes()).hexdigest()
    evidence = Path(args.evidence_dir) / f"socket-trust-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = home
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    host: subprocess.Popen[str] | None = None
    failures: list[str] = []
    checks: dict[str, object] = {}
    grant_id = ""
    try:
        host = subprocess.Popen(
            [str(binary), "serve"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        checks["ready"] = wait_for_host(host, args.timeout)
        url = pair(
            host,
            f"pair --label trust-probe --scope trust --project {project}",
            args.timeout,
        )
        grant_id = url.split("grant=")[1].split("&")[0]
        checks["trust_url"] = url.split("&secret=")[0]

        trusted = subprocess.run(
            [str(binary), "attach", "--url", url, "--trust", project, "--json"],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=args.timeout,
        )
        checks["trust_exit"] = trusted.returncode
        checks["trust_stdout"] = trusted.stdout.strip()
        checks["trust_stderr"] = trusted.stderr.strip()
        try:
            envelope = json.loads(trusted.stdout)
        except json.JSONDecodeError:
            envelope = {}
        result = envelope.get("result") or {}
        checks["trusted"] = result.get("trusted") is True
        checks["digest_matches"] = result.get("config_sha256") == digest
        if trusted.returncode != 0 or not checks["trusted"] or not checks["digest_matches"]:
            failures.append("the trust grant did not trust the project with its digest")

        rows = read_store(
            home,
            "SELECT config_sha256 FROM project_trust WHERE root = ?",
            (project,),
        )
        checks["trust_row"] = rows
        if not rows or rows[0][0] != digest:
            failures.append("the trust row did not store the config digest")

        audit = read_store(
            home,
            "SELECT actor, action, scope, target FROM audit_events WHERE action = 'project.trust'",
            (),
        )
        checks["audit_rows"] = audit
        if not any(
            row[0] == grant_id
            and row[1] == "project.trust"
            and row[3] == project
            for row in audit
        ):
            failures.append(
                "the project.trust audit row did not name the grant and the project"
            )

        default_url = pair(host, "pair --label read-probe", args.timeout)
        denied = subprocess.run(
            [str(binary), "attach", "--url", default_url, "--trust", project, "--json"],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=args.timeout,
        )
        checks["default_grant_exit"] = denied.returncode
        checks["default_grant_stderr"] = denied.stderr.strip()
        if denied.returncode == 0 or "not_permitted" not in (
            denied.stderr + denied.stdout
        ):
            failures.append("a default grant was not refused with not_permitted")

        default_grant_id = default_url.split("grant=")[1].split("&")[0]
        queue_project = Path(
            tempfile.mkdtemp(prefix="baton-socket-trust-queue-project-")
        ).resolve()
        queue_config = queue_project / "baton.json"
        queue_config.write_text('{"worktree":{"setup":["echo queued"]}}\n')
        queue_digest = hashlib.sha256(queue_config.read_bytes()).hexdigest()
        request_argv = [
            str(binary),
            "attach",
            "--url",
            default_url,
            "--request-trust",
            str(queue_project),
            "--json",
        ]
        queued = subprocess.run(
            request_argv,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=args.timeout,
        )
        checks["queue_exit"] = queued.returncode
        checks["queue_stdout"] = queued.stdout.strip()
        checks["queue_stderr"] = queued.stderr.strip()
        try:
            queue_result = json.loads(queued.stdout).get("result") or {}
        except json.JSONDecodeError:
            queue_result = {}
        request_id = queue_result.get("id")
        checks["queue_result"] = queue_result
        if (
            queued.returncode != 0
            or queue_result.get("requested") is not True
            or queue_result.get("status") != "pending"
            or queue_result.get("config_sha256") != queue_digest
        ):
            failures.append("the default grant did not queue a pending trust request")

        repeat = subprocess.run(
            request_argv,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=args.timeout,
        )
        try:
            repeat_result = json.loads(repeat.stdout).get("result") or {}
        except json.JSONDecodeError:
            repeat_result = {}
        checks["repeat_result"] = repeat_result
        if repeat_result.get("requested") is not False or repeat_result.get("id") != request_id:
            failures.append("a repeated request did not return the pending row")

        queue_rows = read_store(
            home,
            "SELECT status, actor, config_sha256 FROM trust_requests WHERE id = ?",
            (request_id,),
        )
        checks["queue_rows"] = queue_rows
        if queue_rows != [
            ("pending", f"read-probe ({default_grant_id})", queue_digest)
        ]:
            failures.append("the queued row did not record the grant, label, and digest")
        queued_trust = read_store(
            home,
            "SELECT config_sha256 FROM project_trust WHERE root = ?",
            (str(queue_project),),
        )
        checks["queue_trust_rows"] = queued_trust
        if queued_trust:
            failures.append("a queued request wrote a trust row")

        # A socket host keeps serving when stdin closes, so stop it the way a
        # person does at the terminal with a signal.
        host.terminate()
        checks["host_exit"] = host.wait(timeout=args.timeout)
        if checks["host_exit"] not in (0, -15):
            failures.append("the host did not exit cleanly on SIGTERM")
        host = None

        summary = {
            "passed": not failures,
            "binary": binary_identity(binary),
            "checks": checks,
            "failures": failures,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if not failures else 1
    finally:
        if host is not None:
            host.kill()
            host.wait(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
