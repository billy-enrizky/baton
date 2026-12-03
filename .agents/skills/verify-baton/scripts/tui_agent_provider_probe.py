#!/usr/bin/env python3
"""Prove that `baton -p <configured-agent>` starts that agent in the TUI."""

from __future__ import annotations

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

FAKE_AGENT = r'''#!/usr/bin/env python3
import json, sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

session_id = "fake-session"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except Exception:
        continue
    method = frame.get("method")
    message_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": message_id, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "ZQ7"}},
        }})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "state_update", "state": "idle",
                       "stopReason": "end_turn"},
        }})
        send({"jsonrpc": "2.0", "id": message_id, "result": {"stopReason": "end_turn"}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--max-reply-ms", type=int, default=1000)
    parser.add_argument(
        "--settle-ms",
        type=int,
        default=750,
        help="wait after the composer before typing so the warm runtime is ready",
    )
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    home = Path(tempfile.mkdtemp(prefix="baton-agent-provider-"))
    agent = home / "fake_agent.py"
    agent.write_text(FAKE_AGENT)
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

    evidence = Path(args.evidence_dir) / f"agent-provider-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(Path.cwd())
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "fake"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()

    marks: dict[str, float] = {}

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                marks[key] = time.time()
                return True
        return False

    banner_named_agent = False
    replied = False
    try:
        assert wait_for("Ask anything", 20, "composer"), "composer missing"
        banner_named_agent = wait_for("fake/fake-model", 10, "banner")
        if args.settle_ms > 0:
            time.sleep(args.settle_ms / 1000)
        prompt = "Reply with only the answer to nineteen plus twenty-three, as digits."
        for character in prompt:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        sent = time.time()
        os.write(master, b"\r")
        replied = wait_for("ZQ7", args.timeout, "reply")
        time.sleep(0.5)
        pump(master, 0.1, transcript)
        os.write(master, b"\x03")
        time.sleep(0.2)
        pump(master, 0.1, transcript)
        os.write(master, b"/quit")
        os.write(master, b"\r")
        time.sleep(0.2)
    finally:
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen)
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(home, ignore_errors=True)

    metrics = {
        "banner_named_agent": banner_named_agent,
        "replied": replied,
        "reply_ms": int((marks["reply"] - sent) * 1000) if "reply" in marks else None,
        "max_reply_ms": args.max_reply_ms,
    }
    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "agent-provider-probe-latest.path").write_text(
        str(evidence)
    )
    print(json.dumps(metrics))
    within_budget = (
        metrics["reply_ms"] is not None and metrics["reply_ms"] <= args.max_reply_ms
    )
    return 0 if banner_named_agent and replied and within_budget else 1


if __name__ == "__main__":
    sys.exit(main())
