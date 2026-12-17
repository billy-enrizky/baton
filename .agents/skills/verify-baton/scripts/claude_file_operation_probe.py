#!/usr/bin/env python3
"""Prove a Claude Write names a creation when the file is new."""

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

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    send({
        "type": "assistant",
        "session_id": "file-op-claude",
        "message": {"content": [
            {"type": "tool_use", "id": "call-create", "name": "Write", "input": {"file_path": "created.txt", "content": "new"}},
            {"type": "tool_use", "id": "call-write", "name": "Write", "input": {"file_path": "existing.txt", "content": "again"}},
            {"type": "tool_use", "id": "call-edit", "name": "Edit", "input": {"file_path": "existing.txt", "old_string": "x", "new_string": "y"}},
        ]},
    })
    send({
        "type": "user",
        "session_id": "file-op-claude",
        "message": {"content": [
            {"type": "tool_result", "tool_use_id": "call-create", "is_error": False, "content": "created"},
            {"type": "tool_result", "tool_use_id": "call-write", "is_error": False, "content": "wrote"},
            {"type": "tool_result", "tool_use_id": "call-edit", "is_error": False, "content": "edited"},
        ]},
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": "FILES_DONE",
        "session_id": "file-op-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
    break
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
    root = Path(tempfile.mkdtemp(prefix="baton-claude-file-op-"))
    home = root / "home"
    project = root / "project"
    claude_dir = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_dir, bin_dir):
        path.mkdir()
    (project / "existing.txt").write_text("x\n")
    claude = bin_dir / "claude"
    claude.write_text(FAKE_CLAUDE)
    claude.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_dir),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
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
        evidence_turn = Path(args.evidence_dir) / f"claude-file-op-turn-{int(time.time())}"
        evidence_turn.mkdir(parents=True, exist_ok=True)
        (evidence_turn / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("created row", "createdcreated.txt" in compact))
        checks.append(("write row", "Writeexisting.txt" in compact))
        checks.append(("edit row", "Editexisting.txt" in compact))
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
    evidence = Path(args.evidence_dir) / f"claude-file-op-{int(time.time())}"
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
