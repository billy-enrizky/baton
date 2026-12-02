#!/usr/bin/env python3
"""Prove /remote lists a live host's threads and reads one transcript."""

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
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.05, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-remote-tui-"))
    host_home = root / "host-home"
    tui_home = root / "tui-home"
    project = root / "project"
    for path in (host_home, tui_home, project):
        path.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("# remote probe\n")
    subprocess.run(["git", "add", "."], cwd=project, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=project, check=True)
    env = {**os.environ, "BATON_HOME": str(host_home)}
    subprocess.run(
        [str(BINARY), "new", "seed thread", "-C", str(project)],
        env=env,
        check=True,
        capture_output=True,
    )
    db = sqlite3.connect(host_home / "baton.sqlite")
    thread_id = db.execute("select id from threads where title='seed thread'").fetchone()[0]
    db.execute(
        "insert into messages (thread_id, turn, role, provider, model, text, created_at) values (?, 1, 'user', 'codex', null, 'REMOTE NEEDLE', '2026-12-01T10:00:00.000Z')",
        (thread_id,),
    )
    db.commit()
    db.close()

    host_pid, host_master = pty.fork()
    if host_pid == 0:
        os.chdir(root)
        os.execvpe(str(BINARY), [str(BINARY), "serve"], {**env, "TERM": "xterm-256color"})
    set_size(host_master, 120, 40)
    host_transcript = bytearray()
    assert wait_for(host_master, "host ready", 20, host_transcript, 120, 40), "host ready"
    os.write(host_master, f"pair --scope read --project {project}\r".encode())
    url = None
    deadline = time.time() + 15
    while url is None:
        pump(host_master, 0.1, host_transcript)
        match = re.search(rb"baton://local#[^\s\x1b]+", bytes(host_transcript))
        if match:
            url = match.group(0).decode()
        if time.time() > deadline:
            raise SystemExit("pair printed no URL")

    grant_label = re.search(r"grant=([0-9a-f-]+)", url).group(1)[:8]
    tui_pid, tui_master = pty.fork()
    if tui_pid == 0:
        os.chdir(project)
        os.execvpe(
            str(BINARY),
            [str(BINARY), "--yolo", "--mode", "single"],
            {**os.environ, "BATON_HOME": str(host_home), "TERM": "xterm-256color", "VISUAL": "/bin/true", "EDITOR": "/bin/true"},
        )
    set_size(tui_master, 120, 36)
    transcript = bytearray()
    checks = {}
    try:
        assert wait_for(tui_master, "Ask anything", 20, transcript, 120, 36), "composer"
        for ch in f"/remote {url}":
            os.write(tui_master, ch.encode())
            pump(tui_master, 0.005, transcript)
        os.write(tui_master, b"\r")
        checks["picker lists the host thread"] = wait_for(
            tui_master, "seed thread", 20, transcript, 120, 36
        )
        checks["picker names its actions"] = wait_for(
            tui_master, "enter open | esc close", 5, transcript, 120, 36
        )
        os.write(tui_master, b"\r")
        checks["transcript shows the remote message"] = wait_for(
            tui_master, "REMOTE NEEDLE", 20, transcript, 120, 36
        )
        checks["view names the grant"] = wait_for(
            tui_master, f"grant {grant_label}", 5, transcript, 120, 36
        )
        db = sqlite3.connect(host_home / "baton.sqlite")
        db.execute(
            "insert into turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at, owner_pid, owner_start, owner_grant_id) values (?, 1, 'codex', null, 'running', null, null, '2026-12-01T10:00:00.000Z', null, null, null, null)",
            (thread_id,),
        )
        db.commit()
        db.close()
        os.write(tui_master, b"f")
        checks["view shows the running turn"] = wait_for(
            tui_master, "running 1", 10, transcript, 120, 36
        )
        checks["view offers to pause follow"] = wait_for(
            tui_master, "f pause", 5, transcript, 120, 36
        )
        db = sqlite3.connect(host_home / "baton.sqlite")
        db.execute(
            "update turns set phase='completed', ended_at='2026-12-01T10:00:05.000Z' where thread_id=?",
            (thread_id,),
        )
        db.commit()
        db.close()
        checks["follow refreshes to idle"] = wait_for(
            tui_master, "idle", 10, transcript, 120, 36
        )
        view_screen = screen_text(transcript, 120, 36)
        os.write(tui_master, b"\x1b")
        checks["escape returns to the composer"] = wait_for(
            tui_master, "Ask anything", 5, transcript, 120, 36
        )
        checks["secret is never drawn"] = url.split("secret=")[1] not in screen_text(transcript, 120, 36)
    finally:
        try:
            os.write(tui_master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(tui_pid, 5)
        try:
            os.write(host_master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(host_pid, 5)

    evidence = Path("local_docs/verification/evidence") / f"remote-tui-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
    (evidence / "screen-view.txt").write_text(view_screen)
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path("local_docs/verification/evidence") / "remote-tui-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
