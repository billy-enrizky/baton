#!/usr/bin/env python3
"""Prove a queued trust request is approved in the real TUI.

A host queues a request through `baton attach --request-trust`; this probe then
opens the TUI against the same home, drives /trust, checks the exact setup
command and the requesting grant, approves, and reads back the queue row, the
trust row, and the project.trust audit row.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pty
import select
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    wait_for,
)


def screen_lines(transcript: bytearray, width: int, height: int) -> list[str]:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return [line.rstrip() for line in parsed.lines()]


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
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-trust-queue-"))
    home = root / "home"
    project = root / "project"
    home.mkdir(parents=True, exist_ok=True)
    project.mkdir(parents=True, exist_ok=True)
    config = project / "baton.json"
    config.write_text('{"worktree":{"setup":["echo queued-by-tui"]}}\n')
    digest = hashlib.sha256(config.read_bytes()).hexdigest()
    cwd = str(project)
    project_text = str(project.resolve())
    live_project = root / "live-project"
    live_project.mkdir()
    live_config = live_project / "baton.json"
    live_config.write_text('{"worktree":{"setup":["echo live-request"]}}\n')
    live_digest = hashlib.sha256(live_config.read_bytes()).hexdigest()
    live_project_text = str(live_project.resolve())

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    transcript = bytearray()
    checks: dict[str, object] = {}
    failures: list[str] = []
    host: subprocess.Popen[str] | None = None
    request_id = None
    try:
        host = subprocess.Popen(
            [str(binary), "serve"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        checks["host ready"] = wait_for_host(host, args.timeout)
        url = pair(host, "pair --label tui-probe", args.timeout)
        queued = subprocess.run(
            [
                str(binary),
                "attach",
                "--url",
                url,
                "--request-trust",
                project_text,
                "--json",
            ],
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=args.timeout,
        )
        checks["attach exit"] = queued.returncode
        try:
            result = json.loads(queued.stdout).get("result") or {}
        except json.JSONDecodeError:
            result = {}
        request_id = result.get("id")
        checks["queued"] = (
            queued.returncode == 0
            and result.get("requested") is True
            and result.get("status") == "pending"
            and result.get("config_sha256") == digest
        )
        if not checks["queued"]:
            failures.append(
                f"attach did not queue a pending request: {queued.stdout} {queued.stderr}"
            )
        host.terminate()
        checks["host exit"] = host.wait(timeout=args.timeout)
        host = None

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, args.width, args.height)
        try:
            checks["tui ready"] = wait_for(master, "Ask anything", args.timeout, transcript)
            pump(master, 2.0, transcript)
            os.write(master, b"/trust\r")
            pump(master, 1.5, transcript)
            checks["picker"] = any(
                "trust requests | enter review" in line
                for line in screen_lines(transcript, args.width, args.height)
            )
            checks["request row"] = any(
                "tui-probe" in line
                for line in screen_lines(transcript, args.width, args.height)
            )
            os.write(master, b"\r")
            pump(master, 1.5, transcript)
            rendered = "\n".join(screen_lines(transcript, args.width, args.height))
            checks["exact hook"] = "$ echo queued-by-tui" in rendered
            checks["requester"] = (
                "requested by" in rendered and "tui-probe" in rendered
            )
            os.write(master, b"\r")
            pump(master, 1.5, transcript)
            checks["approved notice"] = any(
                "approved trust for" in line
                for line in screen_lines(transcript, args.width, args.height)
            )
            connection = sqlite3.connect(str(Path(home) / "baton.sqlite"), timeout=5)
            try:
                connection.execute(
                    "INSERT INTO trust_requests (project, config_sha256, grant_id, actor, requested_at, status)"
                    " VALUES (?, ?, ?, ?, ?, 'pending')",
                    (
                        live_project_text,
                        live_digest,
                        "grant-live",
                        "live-client",
                        "2026-12-21T00:00:00.000Z",
                    ),
                )
                connection.commit()
            finally:
                connection.close()
            checks["live request notice"] = False
            for _ in range(40):
                pump(master, 0.25, transcript)
                if any(
                    "1 trust request waiting" in line and "/trust" in line
                    for line in screen_lines(transcript, args.width, args.height)
                ):
                    checks["live request notice"] = True
                    break
        finally:
            try:
                os.write(master, b"\x03")
                pump(master, 0.3, transcript)
                os.write(master, b"\x03")
            except OSError:
                pass
            reap(pid, 5)

        queue_rows = read_store(
            home,
            "SELECT status, decided_by, config_sha256 FROM trust_requests WHERE id = ?",
            (request_id,),
        )
        checks["queue row"] = queue_rows
        if queue_rows != [("approved", "tui", digest)]:
            failures.append(f"the queue row was not approved by the TUI: {queue_rows}")
        trust_rows = read_store(
            home,
            "SELECT config_sha256 FROM project_trust WHERE root = ?",
            (project_text,),
        )
        checks["trust row"] = trust_rows
        if trust_rows != [(digest,)]:
            failures.append(f"the trust row did not store the digest: {trust_rows}")
        audit = read_store(
            home,
            "SELECT actor, action, target FROM audit_events WHERE action = 'project.trust'",
            (),
        )
        checks["audit"] = audit
        if not any(
            row[0] == "tui" and row[1] == "project.trust" and row[2] == project_text
            for row in audit
        ):
            failures.append(f"the approval was not audited: {audit}")

        passed = not failures and all(
            value is not False for value in checks.values()
        )
        evidence = Path(args.evidence_dir) / f"trust-queue-{int(time.time())}-{os.getpid()}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(
            "\n".join(screen_lines(transcript, args.width, args.height)) + "\n"
        )
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": checks,
            "failures": failures,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if passed else 1
    finally:
        if host is not None:
            host.kill()
            host.wait(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
