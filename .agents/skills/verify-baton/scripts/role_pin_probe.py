#!/usr/bin/env python3
"""Prove /role pins an empty thread and its prompt reaches the harness."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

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
        home = os.environ.get("BATON_HOME", ".")
        with open(os.path.join(home, "captured-thread-start.json"), "w") as file:
            json.dump(frame, file)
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


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--binary",
        default="~/.cargo/bin/baton",
        help="Baton executable to drive (default: ~/.cargo/bin/baton)",
    )
    parser.add_argument(
        "--evidence-dir",
        default="local_docs/verification/evidence",
        help="Directory for the timestamped evidence folder",
    )
    return parser.parse_args()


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
    args = parse_args()
    binary = Path(args.binary).expanduser().resolve()
    evidence_dir = Path(args.evidence_dir).expanduser()
    root = Path(tempfile.mkdtemp(prefix="baton-role-pin-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir()
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultModels": {"codex": "gateway/role-default"}}) + "\n"
    )
    env = {
        **os.environ,
        "BATON_HOME": str(home),
        "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
        "TERM": "xterm-256color",
        "VISUAL": "/bin/true",
        "EDITOR": "/bin/true",
    }
    checks = {}
    error = None
    pid = None
    master = None
    reaped = False
    transcript = bytearray()
    try:
        if not binary.is_file():
            raise FileNotFoundError(f"baton binary not found: {binary}")
        pid, master = pty.fork()
        if pid == 0:
            try:
                os.chdir(project)
                os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single"], env)
            except Exception:
                os._exit(127)
        set_size(master, 120, 36)
        assert wait_for(master, "Ask anything", 20, transcript, 120, 36), "composer"
        pump(master, 1.0, transcript)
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
        captured_path = home / "captured-turn.json"
        if captured_path.exists():
            text = json.dumps(json.loads(captured_path.read_text()))
            role_at = text.find("You are Baton's implementor.")
            user_at = text.find("hello role")
            checks["role prompt reached the harness"] = (
                role_at >= 0 and user_at >= 0 and role_at < user_at
            )
        else:
            checks["role prompt reached the harness"] = False
        thread_start_path = home / "captured-thread-start.json"
        if thread_start_path.exists():
            frame = json.loads(thread_start_path.read_text())
            checks["role pin used the provider default model"] = (
                frame.get("params", {}).get("model") == "gateway/role-default"
            )
        else:
            checks["role pin used the provider default model"] = False
        for ch in "/quit":
            os.write(master, ch.encode())
            pump(master, 0.02, transcript)
        assert wait_for(master, "│/quit", 2, transcript, 120, 36), "quit composer"
        pump(master, 0.1, transcript)
        # A completion Enter may arrive first while the suggestion list is open.
        try:
            os.write(master, b"\r")
            pump(master, 0.3, transcript)
            os.write(master, b"\r")
        except OSError:
            pass
        checks["clean exit"] = reap(pid, 10) == 0
        reaped = True
    except Exception as exc:
        error = str(exc)
    finally:
        if pid is not None and master is not None and not reaped:
            try:
                os.write(master, b"\x03")
            except OSError:
                pass
            try:
                checks["clean exit"] = reap(pid, 10) == 0
            except Exception as exc:
                checks.setdefault("cleanup", False)
                if error is None:
                    error = f"cleanup: {exc}"
        try:
            shutil.rmtree(root)
        except OSError as exc:
            checks["temp cleanup"] = False
            if error is None:
                error = f"cleanup: {exc}"
        evidence = evidence_dir / f"role-pin-probe-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        summary = dict(checks)
        summary["passed"] = error is None and bool(checks) and all(checks.values())
        if binary.is_file():
            summary["binary"] = {
                "path": str(binary),
                "sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            }
        else:
            summary["binary"] = {"path": str(binary)}
        if error is not None:
            summary["error"] = error
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
        (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        (evidence_dir / "role-pin-probe-latest.path").write_text(str(evidence))
        print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
