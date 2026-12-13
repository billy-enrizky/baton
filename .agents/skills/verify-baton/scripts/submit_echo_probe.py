#!/usr/bin/env python3
"""Measure how fast a submitted message and spinner reach the installed TUI."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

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

native_id = f"fake-native-{os.getpid()}"
turns = 0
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        turn_id = f"fake-turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        time.sleep(float(os.environ.get("DELAY_SECONDS", "10")))
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {
            "threadId": native_id, "turnId": turn_id,
            "itemId": f"fake-message-{turns}", "delta": "LATE_REPLY"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id,
            "turn": {"id": turn_id, "status": "completed",
                     "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": "LATE_REPLY"}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--delay", type=float, default=10.0)
    parser.add_argument("--mode", default="single", choices=["single", "orchestrate"])
    parser.add_argument("--max-echo-ms", type=int, default=300)
    parser.add_argument("--max-spinner-ms", type=int, default=300)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    home = Path(tempfile.mkdtemp(prefix="baton-echo-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-echo-repo-"))
    fake_bin = Path(tempfile.mkdtemp(prefix="baton-echo-bin-"))
    evidence = Path(args.evidence_dir) / f"submit-echo-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    metrics: dict[str, object] = {"binary": str(binary), "mode": args.mode}
    try:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX)
        agent.chmod(0o755)
        codex = fake_bin / "codex"
        codex.write_text("#!/bin/sh\nexec " + repr(sys.executable) + " " + repr(str(agent)) + " \"$@\"\n")
        codex.chmod(0o755)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
        (repo / "README.md").write_text("echo probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            env = os.environ.copy()
            env["BATON_HOME"] = str(home)
            env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
            env["DELAY_SECONDS"] = str(args.delay)
            env["TERM"] = "xterm-256color"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", args.mode, "-C", str(repo)],
                env,
            )
        set_size(master, 120, 36)
        transcript = bytearray()
        screen = Screen(120, 36)
        offset = 0
        decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

        def read_screen() -> str:
            nonlocal offset
            if offset < len(transcript):
                screen.feed(decoder.decode(bytes(transcript[offset:]), final=False))
                offset = len(transcript)
            return "\n".join(screen.lines())

        def wait(predicate, timeout: float) -> float | None:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.005, transcript)
                if predicate(read_screen()):
                    return time.time()
            return None

        assert wait(lambda text: "Ask anything" in text, 20) is not None, "composer missing"
        for character in "hi":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        sent = time.time()
        echoed = wait(lambda text: "› hi" in text, args.max_echo_ms / 1000 + 2)
        spinner_mark = wait(
            lambda text: any(frame in text for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"), args.max_spinner_ms / 1000 + 2
        )
        (evidence / "screen-echo.txt").write_text(read_screen())
        metrics["echo_ms"] = int((echoed - sent) * 1000) if echoed else None
        metrics["spinner_ms"] = int((spinner_mark - sent) * 1000) if spinner_mark else None
        metrics["echo_seen"] = echoed is not None
        metrics["spinner_seen"] = spinner_mark is not None
        reply = wait(lambda text: "LATE_REPLY" in text, args.delay + 10)
        metrics["reply_seen"] = reply is not None
        metrics["reply_ms"] = int((reply - sent) * 1000) if reply else None
        metrics["max_echo_ms"] = args.max_echo_ms
        metrics["max_spinner_ms"] = args.max_spinner_ms
        (evidence / "screen-reply.txt").write_text(read_screen())
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except NameError:
            pass
        for path in (home, repo, fake_bin):
            shutil.rmtree(path, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "submit-echo-latest.path").write_text(str(evidence))
    print(json.dumps(metrics))
    ok = (
        metrics.get("echo_seen") is True
        and metrics["echo_ms"] is not None
        and metrics["echo_ms"] <= args.max_echo_ms
        and metrics.get("spinner_seen") is True
        and metrics["spinner_ms"] is not None
        and metrics["spinner_ms"] <= args.max_spinner_ms
        and metrics.get("reply_seen") is True
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
