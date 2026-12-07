#!/usr/bin/env python3
"""Prove a cancelled ACP turn stops its open tool row.

A fake ACP agent answers a prompt with an in-progress tool call, then answers
the cancel request and the prompt with `stopReason: cancelled`. The probe drives
the real TUI, waits for the tool row, presses Ctrl+C, and requires the row to
render as stopped instead of staying active. No model turn is spent.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_AGENT = r'''#!/usr/bin/env python3
import json, os, sys

log_path = "__FAKE_LOG__"
def log(message):
    if not log_path:
        return
    try:
        with open(log_path, "a") as handle:
            handle.write(message + "\n")
    except OSError:
        pass

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

session_id = "cancelled-session"
prompt_id = None
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except Exception:
        continue
    method = frame.get("method")
    message_id = frame.get("id")
    log(f"{method} id={message_id}")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": message_id, "result": {}})
    elif method == "session/prompt":
        prompt_id = message_id
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-cancelled",
                       "title": "bash sleep 99", "status": "in_progress"},
        }})
    elif method == "session/cancel":
        if message_id is not None:
            send({"jsonrpc": "2.0", "id": message_id, "result": {}})
        if prompt_id is not None:
            send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "cancelled"}})
            prompt_id = None
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-cancelled-tool-"))
    home = root / "home"
    work = root / "work"
    home.mkdir()
    work.mkdir()
    evidence = Path(args.evidence_dir).resolve() / f"cancelled-tool-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    agent = home / "fake_agent.py"
    agent.write_text(
        FAKE_AGENT.replace("__FAKE_LOG__", str(evidence / "fake-frames.log"))
    )
    (evidence / "fake_agent.py").write_text(agent.read_text())
    agent.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "fake": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "model": "fake-model",
                    }
                }
            }
        )
    )

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["FAKE_LOG"] = str(evidence / "fake-frames.log")
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "fake"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                return True
        return False

    passed = False
    error = None
    stopped_visible = False
    try:
        if not wait_for("Ask anything", 20):
            raise RuntimeError("the composer did not appear")
        time.sleep(0.75)
        for character in "run the tool":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        if not wait_for("bash sleep 99", args.timeout):
            raise RuntimeError("the tool row did not appear")
        os.write(master, b"\x03")
        stopped_visible = wait_for("(stopped)", args.timeout)
        if not stopped_visible:
            raise RuntimeError("the cancelled tool row never showed (stopped)")
        text = screen_text(transcript, args.width, args.height)
        if "bash sleep 99" not in text:
            raise RuntimeError("the stopped tool lost its label")
        (evidence / "screen.txt").write_text(text + "\n")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        (evidence / "screen-failed.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "stopped_visible": stopped_visible,
            "exit_code": exit_code,
            "error": error,
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        for path in sorted(root.rglob("*"), key=lambda p: len(p.parts), reverse=True):
            if path.is_file() or path.is_symlink():
                path.unlink()
            elif path.is_dir():
                path.rmdir()
        root.rmdir()
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
