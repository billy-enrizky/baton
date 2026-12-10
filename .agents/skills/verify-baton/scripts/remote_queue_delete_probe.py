#!/usr/bin/env python3
"""Prove the installed attach queue list and single-item delete end to end."""

from __future__ import annotations

import argparse
import json
import os
import select
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path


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


def run(binary: Path, env: dict[str, str], args: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(binary), *args],
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".local/bin/baton"))
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    home = Path(tempfile.mkdtemp(prefix="baton-rq-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-rq-repo-"))
    evidence = Path(args.evidence_dir) / f"remote-queue-delete-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["BATON_HOME"] = str(home)
    env.pop("CODEX_API_KEY", None)
    env.pop("OPENAI_API_KEY", None)
    proc: subprocess.Popen[str] | None = None
    summary: dict[str, object] = {"binary": str(binary), "passed": False}
    try:
        new = run(binary, env, ["-C", str(repo), "new", "remote queue probe"])
        assert new.returncode == 0, new.stderr
        with sqlite3.connect(home / "baton.sqlite") as db:
            row = db.execute(
                "SELECT id FROM threads WHERE title = ? ORDER BY rowid DESC LIMIT 1",
                ("remote queue probe",),
            ).fetchone()
            assert row is not None, "baton new did not create the probe thread"
            thread_id = row[0]
            now = datetime.now(timezone.utc).isoformat()
            db.executemany(
                "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
                [(thread_id, text, now) for text in ("queue first", "queue second")],
            )
            db.commit()
        summary["thread_id"] = thread_id

        proc = subprocess.Popen(
            [str(binary), "serve"],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert proc.stdin is not None and proc.stdout is not None and proc.stderr is not None
        deadline = time.time() + 10
        ready = False
        stderr_lines: list[str] = []
        while time.time() < deadline:
            line = read_line(proc.stderr, min(0.5, max(0.0, deadline - time.time())))
            if line is None:
                if proc.poll() is not None:
                    break
                continue
            stderr_lines.append(line)
            if "host ready" in line:
                ready = True
                break
        assert ready, "\n".join(stderr_lines)
        proc.stdin.write("pair --label queue-probe --scope read --scope operate\n")
        proc.stdin.flush()
        url = None
        deadline = time.time() + 10
        while time.time() < deadline:
            line = read_line(proc.stdout, min(0.5, max(0.0, deadline - time.time())))
            if line and line.startswith("baton://local#"):
                url = line
                break
        assert url is not None, "pair did not print a URL"
        summary["url_redacted"] = url.split("secret=", 1)[0] + "secret=<redacted>"
        fragment = url.split("#", 1)[1]
        fields = dict(field.split("=", 1) for field in fragment.split("&"))
        grant_id = fields["grant"]

        def attach(*extra: str) -> tuple[subprocess.CompletedProcess[str], dict]:
            result = run(binary, env, ["attach", "--url", url, "--thread", thread_id, *extra])
            assert result.returncode == 0, result.stderr
            return result, json.loads(result.stdout)

        _listed, queue = attach("--queue", "--json")
        assert queue["count"] == 2, queue
        assert [item["text"] for item in queue["queue"]] == ["queue first", "queue second"]
        queue_id = queue["queue"][0]["id"]
        summary["queue_id"] = queue_id
        summary["listed"] = queue

        _deleted, delete = attach(
            "--delete-queue", str(queue_id), "--idempotency-key", "installed-queue-delete-1", "--json"
        )
        assert delete["deleted"] is True and delete["replayed"] is False, delete
        summary["deleted"] = delete

        _replay, replay_body = attach(
            "--delete-queue", str(queue_id), "--idempotency-key", "installed-queue-delete-1", "--json"
        )
        assert replay_body["replayed"] is True, replay_body
        summary["replay"] = replay_body

        _, after = attach("--queue", "--json")
        assert after["count"] == 1 and after["queue"][0]["text"] == "queue second", after
        summary["after"] = after

        audit = run(binary, env, ["audit", "list", "--json", "--limit", "20"])
        assert audit.returncode == 0, audit.stderr
        events = json.loads(audit.stdout)["events"]
        queue_rows = [event for event in events if event["action"] == "queue.delete"]
        assert len(queue_rows) == 1, events
        assert queue_rows[0]["actor"] == grant_id
        assert queue_rows[0]["scope"] == "operate"
        assert queue_rows[0]["target"] == thread_id
        summary["audit"] = queue_rows[0]
        summary["commands"] = {
            "list": f"attach --thread {thread_id} --queue --json",
            "delete": f"attach --thread {thread_id} --delete-queue {queue_id} --idempotency-key installed-queue-delete-1 --json",
            "replay": f"attach --thread {thread_id} --delete-queue {queue_id} --idempotency-key installed-queue-delete-1 --json",
        }
        summary["passed"] = True
    finally:
        if proc is not None:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
        summary["host_returncode"] = None if proc is None else proc.returncode
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
        (Path(args.evidence_dir) / "remote-queue-delete-latest.path").write_text(str(evidence))
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(repo, ignore_errors=True)
    print(json.dumps(summary, indent=2))
    return 0 if summary.get("passed") is True else 1


if __name__ == "__main__":
    sys.exit(main())
