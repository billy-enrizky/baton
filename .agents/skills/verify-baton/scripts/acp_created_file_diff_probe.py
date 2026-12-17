#!/usr/bin/env python3
"""Prove an ACP created file is the turn diff even outside a git checkout."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import sys

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

def update(value):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "acp-diff-1", "update": value}})

for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-diff-1"}})
    elif method in {"session/resume", "session/load", "session/set_model", "session/set_mode", "session/set_config_option"}:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "call-create",
            "title": "Write",
            "status": "completed",
            "locations": [{"path": "created.txt"}],
            "content": [{
                "type": "diff",
                "path": "created.txt",
                "newText": "hello from acp\nsecond line\n",
            }],
        })
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "DIFF_DONE"}})
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    evidence = Path(args.evidence_dir).resolve() / f"acp-created-diff-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="baton-acp-created-diff-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    agy = bin_dir / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            (
                "composer",
                wait_for_screen(master, "Ask anything", 20, transcript, args.width, args.height),
            )
        )
        os.write(master, b"hi\r")
        checks.append(
            (
                "turn done",
                wait_for_screen(master, "DIFF_DONE", 20, transcript, args.width, args.height),
            )
        )
        os.write(master, b"/review\r")
        checks.append(
            (
                "review opens",
                wait_for_screen(master, "created.txt", 10, transcript, args.width, args.height),
            )
        )
        pump(master, 0.3, transcript)
        screen = screen_text(transcript, args.width, args.height)
        compact = "".join(screen.split())
        checks.append(("created file row", "created.txt:1" in compact))
        checks.append(("review counts", "2changedlines" in compact))
        checks.append(("created hunk line", "+hellofromacp" in compact))
        checks.append(("second created line", "secondline" in compact))
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    passed = all(ok for _, ok in checks)
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
