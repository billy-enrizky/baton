#!/usr/bin/env python3
"""Prove an interrupted turn continues once after the TUI restarts."""

from __future__ import annotations

import json
import os
import pty
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()
PROMPT = "Run the long fake turn and finish with AUTO CONTINUED."

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-auto", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-auto", "status": "inProgress"}}})
        for index in range(80):
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-auto",
                    "turnId": "turn-auto",
                    "itemId": "msg-auto",
                    "delta": "chunk %d " % index,
                },
            })
            time.sleep(0.05)
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-auto",
                "turn": {
                    "id": "turn-auto",
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "msg-auto", "text": "AUTO CONTINUED"}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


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
    root = Path(tempfile.mkdtemp(prefix="baton-auto-continue-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir()
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(0o755)
    (home / "config.json").write_text(json.dumps({"defaultProvider": "codex"}) + "\n")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=project, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("# auto continuation probe\n")
    subprocess.run(["git", "add", "."], cwd=project, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=project, check=True)
    env = {
        **os.environ,
        "BATON_HOME": str(home),
        "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
        "TERM": "xterm-256color",
        "VISUAL": "/bin/true",
        "EDITOR": "/bin/true",
    }
    checks = {}

    def launch():
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(project)
            os.execvpe(str(BINARY), [str(BINARY), "--yolo", "--mode", "single"], env)
        set_size(master, 120, 36)
        return pid, master

    # First run: start the long turn, then kill the TUI mid-turn.
    pid, master = launch()
    transcript = bytearray()
    assert wait_for(master, "Ask anything", 20, transcript, 120, 36), "composer"
    for ch in PROMPT:
        os.write(master, ch.encode())
        pump(master, 0.005, transcript)
    os.write(master, b"\r")
    deadline = time.time() + 20
    running = False
    while time.time() < deadline:
        pump(master, 0.05, transcript)
        db = sqlite3.connect(home / "baton.sqlite")
        phase = db.execute("select phase from turns order by turn desc limit 1").fetchone()
        db.close()
        if phase and phase[0] == "running":
            running = True
            break
    checks["turn was running before the kill"] = running
    os.kill(pid, 9)
    deadline = time.time() + 5
    while time.time() < deadline:
        try:
            done, _ = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            break
        if done == pid:
            break
        time.sleep(0.05)

    # Second run: startup reconciliation and one automatic continuation.
    pid, master = launch()
    transcript = bytearray()
    notice_seen = wait_for(master, "auto-continuing turn", 30, transcript, 120, 36)
    checks["continued turn completed"] = wait_for(
        master, "AUTO CONTINUED", 60, transcript, 120, 36
    )
    checks["auto-continue notice or completed turn"] = (
        notice_seen or checks["continued turn completed"]
    )
    deadline = time.time() + 10
    phases = []
    while time.time() < deadline:
        db = sqlite3.connect(home / "baton.sqlite")
        phases = db.execute("select turn, phase from turns order by turn").fetchall()
        db.close()
        if phases and phases[-1][1] == "completed":
            break
        time.sleep(0.2)
    db = sqlite3.connect(home / "baton.sqlite")
    claims = db.execute("select thread_id, turn from turn_auto_continuations").fetchall()
    details = db.execute(
        "select turn, phase, error, owner_pid, owner_start from turns order by turn"
    ).fetchall()
    db.close()
    if not claims:
        print("root:", root)
        print("turns:", details)
        print("screen tail:", screen_text(transcript, 120, 36)[-600:])
    checks["one continuation claim recorded"] = len(claims) == 1
    checks["latest turn completed"] = bool(phases) and phases[-1][1] == "completed"
    for ch in "/quit":
        os.write(master, ch.encode())
        pump(master, 0.01, transcript)
    os.write(master, b"\r")
    reap(pid, 10)

    evidence = Path("local_docs/verification/evidence") / f"auto-continuation-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
    (Path("local_docs/verification/evidence") / "auto-continuation-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
