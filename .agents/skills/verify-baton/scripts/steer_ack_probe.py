#!/usr/bin/env python3
"""Prove a delivered steer is named and a stop tells the user to follow up."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

def log(line):
    path = os.environ.get("BATON_PROBE_STEER_LOG")
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(line + "\n")

native_id = f"fake-{os.getpid()}"
turn_id = None
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn_id = f"turn-{os.getpid()}"
        log("started")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "turn/started", "params": {"threadId": native_id, "turn": {"id": turn_id}}})
    elif method == "turn/steer":
        log("steer")
        # Hold the acknowledgement so the waiting row is observable.
        time.sleep(1.0)
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "turn/interrupt":
        log("interrupt")
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id,
            "turnId": turn_id,
            "turn": {"id": turn_id, "status": "interrupted", "items": []}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(
    master: int,
    transcript: bytearray,
    width: int,
    height: int,
    needle: str,
    deadline: float,
) -> bool:
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-steer-ack-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir()
    (project / "README.md").write_text("steer ack probe\n")
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.email=test@test",
            "-c",
            "user.name=test",
            "commit",
            "-q",
            "-m",
            "init",
        ],
        cwd=project,
        check=True,
    )
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    method_log = root / "methods.log"

    evidence = Path(args.evidence_dir) / f"steer-ack-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_PROBE_STEER_LOG"] = str(method_log)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "codex", "-m", "fake-model"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        deadline = time.time() + args.timeout
        ready = wait_for(master, transcript, args.width, args.height, "Ask anything", deadline)
        checks.append(("composer", ready))

        os.write(master, b"hi\r")
        deadline = time.time() + args.timeout
        running = wait_for(
            master, transcript, args.width, args.height, "enter steers the live turn", deadline
        )
        checks.append(("running", running))

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            methods = method_log.read_text() if method_log.is_file() else ""
            if "started" in methods.splitlines():
                break
            pump(master, 0.1, transcript)
        time.sleep(0.8)

        os.write(master, b"try this\r")
        deadline = time.time() + args.timeout
        waiting = wait_for(
            master,
            transcript,
            args.width,
            args.height,
            "steer waiting for the harness to pick it up",
            deadline,
        )
        checks.append(("steer waiting row", waiting))
        deadline = time.time() + args.timeout
        delivered = wait_for(
            master,
            transcript,
            args.width,
            args.height,
            "steer delivered to the running turn: try this",
            deadline,
        )
        checks.append(("delivered notice", delivered))
        frame = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "waiting row cleared",
                "steer waiting for the harness to pick it up" not in frame,
            )
        )

        os.write(master, b"\x1b")
        deadline = time.time() + args.timeout
        follow_up = wait_for(
            master,
            transcript,
            args.width,
            args.height,
            "interrupted after the steer landed; send a follow-up to continue",
            deadline,
        )
        checks.append(("follow-up notice", follow_up))
        frame = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(frame + "\n")
        methods = method_log.read_text() if method_log.is_file() else ""
        checks.append(("turn/steer reached the harness", "steer" in methods.splitlines()))
        checks.append(("turn/interrupt reached the harness", "interrupt" in methods.splitlines()))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
    passed = all(ok for _, ok in checks)
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
