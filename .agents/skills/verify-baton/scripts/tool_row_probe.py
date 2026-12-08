#!/usr/bin/env python3
"""Prove tool rows are structured, shell-aware, and identity-bearing."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

COMMAND = "/bin/zsh -lc 'printf TOOL_ROW_OK'"
REPLY = "The tool row is ready."
FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    print(json.dumps({
        "type": "assistant",
        "session_id": "tool-row-claude",
        "message": {
            "content": [{
                "type": "tool_use",
                "id": "tool-row-1",
                "name": "shell",
                "input": {"command": "__COMMAND__"},
            }],
        },
    }), flush=True)
    time.sleep(0.2)
    print(json.dumps({
        "type": "user",
        "session_id": "tool-row-claude",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": "tool-row-1",
                "is_error": False,
            }],
        },
    }), flush=True)
    time.sleep(0.2)
    print(json.dumps({
        "type": "stream_event",
        "session_id": "tool-row-claude",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "__REPLY__"},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "__REPLY__",
        "session_id": "tool-row-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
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
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-tool-row-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(
        FAKE_CLAUDE.replace("__COMMAND__", COMMAND).replace("__REPLY__", REPLY)
    )
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("tool row probe\n")

    evidence = Path(args.evidence_dir) / f"tool-row-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--yolo",
                "--mode",
                "single",
                "-p",
                "claude",
                "-m",
                "claude-test",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    stored_tool = None
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        for character in "show the tool row":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        ready = wait_for_screen(master, REPLY, args.timeout, transcript, args.width, args.height)
        checks.append(("turn completed", ready))
        time.sleep(0.4)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        checks.append(("tool row named", "✓ shell  printf TOOL_ROW_OK" in rendered))
        checks.append(("shell wrapper hidden", "/bin/zsh" not in rendered))
        checks.append(("assistant identity", rendered.count("• claude | claude-test") == 1))
        tool_row = rendered.find("✓ shell  printf TOOL_ROW_OK")
        identity = rendered.find("• claude | claude-test")
        reply = rendered.find(REPLY)
        checks.append(("tool row before identity", -1 < tool_row < identity))
        checks.append(("identity before reply", -1 < identity < reply))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    try:
        connection = sqlite3.connect(f"file:{home / 'baton.sqlite'}?mode=ro", uri=True)
        try:
            rows = list(
                connection.execute(
                    "SELECT text FROM messages WHERE role = 'tool' ORDER BY id"
                )
            )
            stored_tool = rows[0][0] if rows else None
        finally:
            connection.close()
    except sqlite3.Error:
        stored_tool = None
    checks.append(
        (
            "stored raw tool row",
            stored_tool is not None
            and stored_tool.startswith("✓ shell ")
            and "/bin/zsh" in stored_tool,
        )
    )
    summary = {
        "checks": {name: ok for name, ok in checks},
        "stored_tool": stored_tool,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "tool-row-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
