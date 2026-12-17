#!/usr/bin/env python3
"""Prove an ACP Write names a creation when the path is missing."""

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
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "acp-file-1", "update": value}})

def tool(call_id, title, path, status):
    update({
        "sessionUpdate": "tool_call",
        "toolCallId": call_id,
        "title": title,
        "status": status,
        "locations": [{"path": path}],
    })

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-file-1"}})
    elif method in {"session/resume", "session/load", "session/set_model", "session/set_mode", "session/set_config_option"}:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        for call_id, title, path in [
            ("call-create", "Write", "created.txt"),
            ("call-write", "Write", "existing.txt"),
            ("call-edit", "Edit file", "existing.txt"),
        ]:
            tool(call_id, title, path, "pending")
            tool(call_id, title, path, "completed")
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "FILES_DONE"}})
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
    root = Path(tempfile.mkdtemp(prefix="baton-acp-file-op-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    (workdir / "existing.txt").write_text("x\n")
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
                wait_for_screen(master, "FILES_DONE", 20, transcript, args.width, args.height),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        turn_evidence = Path(args.evidence_dir) / f"acp-file-op-turn-{int(time.time())}"
        turn_evidence.mkdir(parents=True, exist_ok=True)
        (turn_evidence / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("created row", "createdcreated.txt" in compact))
        checks.append(("write row", "Writeexisting.txt" in compact))
        checks.append(("edit row", "Editfileexisting.txt" in compact))
        os.write(master, b"/activity\r")
        pump(master, 0.5, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "activity names the creation",
                wait_for_screen(master, "created created.txt", 10, transcript, args.width, args.height),
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    evidence = Path(args.evidence_dir) / f"acp-file-op-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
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
