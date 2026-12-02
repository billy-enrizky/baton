#!/usr/bin/env python3
"""Prove a paired client retries a failed turn through the host engine."""

from __future__ import annotations

import json
import os
import pty
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()
PROMPT = "Reply with exactly RETRY DONE and nothing else. Do not use tools."


def wait_for(master, needle, timeout, transcript):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in bytes(transcript):
            return True
    return False


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-remote-retry-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("# retry probe\n")
    subprocess.run(["git", "add", "."], cwd=project, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=project, check=True)
    env = {**os.environ, "BATON_HOME": str(home)}
    subprocess.run(
        [str(BINARY), "new", "retry thread", "-C", str(project)],
        env=env,
        check=True,
        capture_output=True,
    )
    db = sqlite3.connect(home / "baton.sqlite")
    thread_id = db.execute("select id from threads where title='retry thread'").fetchone()[0]
    db.execute(
        "insert into messages (thread_id, turn, role, provider, model, text, created_at) values (?, 1, 'user', 'codex', null, ?, '2026-12-02T10:00:00.000Z')",
        (thread_id, PROMPT),
    )
    db.execute(
        "insert into turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id) values (?, 1, 'codex', null, 'failed', 'boom', null, '2026-12-02T10:00:00.000Z', '2026-12-02T10:00:01.000Z', null, null, null)",
        (thread_id,),
    )
    db.execute("update threads set permission_mode='default' where id=?", (thread_id,))
    db.commit()
    db.close()

    host_pid, host_master = pty.fork()
    if host_pid == 0:
        os.chdir(root)
        os.execvpe(str(BINARY), [str(BINARY), "serve"], {**env, "TERM": "xterm-256color"})
    set_size(host_master, 120, 40)
    host_transcript = bytearray()
    checks = {}
    try:
        assert wait_for(host_master, b"host ready", 20, host_transcript), "host ready"
        os.write(host_master, f"pair --scope read --scope operate --project {project}\r".encode())
        url = None
        deadline = time.time() + 15
        while url is None:
            pump(host_master, 0.1, host_transcript)
            match = re.search(rb"baton://local#[^\s\x1b]+", bytes(host_transcript))
            if match:
                url = match.group(0).decode()
            if time.time() > deadline:
                raise SystemExit("pair printed no URL")

        retried = subprocess.run(
            [str(BINARY), "attach", "--url", url, "--thread", thread_id, "--retry", "1", "--json"],
            env=env,
            capture_output=True,
            text=True,
        )
        checks["retry accepted"] = retried.returncode == 0 and '"retried": true' in retried.stdout
        if not checks["retry accepted"]:
            print("retry stdout:", retried.stdout)
            print("retry stderr:", retried.stderr)

        deadline = time.time() + 150
        phase = None
        while time.time() < deadline:
            db = sqlite3.connect(home / "baton.sqlite")
            row = db.execute(
                "select turn, phase from turns where thread_id = ? order by turn desc limit 1",
                (thread_id,),
            ).fetchone()
            db.close()
            if row and row[0] > 1:
                phase = row[1]
            if phase in {"completed", "failed", "unverified"} and row and row[0] > 1:
                break
            time.sleep(0.5)
        checks["retried turn completed"] = phase == "completed"
        if phase != "completed":
            db = sqlite3.connect(home / "baton.sqlite")
            rows = db.execute(
                "select turn, provider, model, phase, error from turns where thread_id = ? order by turn",
                (thread_id,),
            ).fetchall()
            db.close()
            print("root:", root)
            print("turns:", rows)

        db = sqlite3.connect(home / "baton.sqlite")
        messages = db.execute(
            "select role, text from messages where thread_id = ? order by id", (thread_id,)
        ).fetchall()
        audit = db.execute(
            "select action, actor, target from audit_events where action = 'turn.submit_request'"
        ).fetchall()
        db.close()
        checks["provider answered the stored prompt"] = any(
            role == "assistant" and "RETRY DONE" in text for role, text in messages
        )
        checks["submit request audited with the grant"] = any(
            target == thread_id and action == "turn.submit_request" for action, _, target in audit
        )
    finally:
        try:
            os.write(host_master, b"\x03")
            time.sleep(0.5)
        except OSError:
            pass
        reap(host_pid, 10)

    evidence = Path("local_docs/verification/evidence") / f"remote-retry-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path("local_docs/verification/evidence") / "remote-retry-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
