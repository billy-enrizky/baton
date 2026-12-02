#!/usr/bin/env python3
"""Prove /role pins an empty thread and its prompt reaches the harness."""

from __future__ import annotations

import json
import os
import pty
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import os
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-role", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        home = os.environ.get("BATON_HOME", ".")
        with open(os.path.join(home, "captured-turn.json"), "w") as file:
            json.dump(frame, file)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-role", "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {"threadId": "native-role", "turnId": "turn-role", "itemId": "msg-role", "delta": "ROLE DONE"},
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {"threadId": "native-role", "turn": {"id": "turn-role", "status": "completed", "items": [{"type": "agentMessage", "id": "msg-role", "text": "ROLE DONE"}]}},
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
    root = Path(tempfile.mkdtemp(prefix="baton-role-pin-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir()
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(0o755)
    env = {
        **os.environ,
        "BATON_HOME": str(home),
        "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
        "TERM": "xterm-256color",
        "VISUAL": "/bin/true",
        "EDITOR": "/bin/true",
    }
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(BINARY), [str(BINARY), "--yolo", "--mode", "single"], env)
    set_size(master, 120, 36)
    transcript = bytearray()
    checks = {}
    try:
        assert wait_for(master, "Ask anything", 20, transcript, 120, 36), "composer"
        for ch in "/role implementor":
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks["role pin notice"] = wait_for(
            master, "role implementor pinned", 5, transcript, 120, 36
        )
        for ch in "hello role":
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks["turn completed"] = wait_for(master, "ROLE DONE", 30, transcript, 120, 36)
        captured = json.loads((home / "captured-turn.json").read_text())
        text = json.dumps(captured)
        checks["role prompt reached the harness"] = (
            "You are Baton's implementor." in text and "hello role" in text
        )
        for ch in "/quit":
            os.write(master, ch.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        reap(pid, 10)
    finally:
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
    evidence = Path("local_docs/verification/evidence") / f"role-pin-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
    (Path("local_docs/verification/evidence") / "role-pin-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
