#!/usr/bin/env python3
"""Prove a structured tool input stays collapsed and expands to a colored table."""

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
from tui_probe import Screen, binary_identity, pump, reap, set_size, unique_suffix  # noqa: E402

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

ARGS = {
    "command": "echo hi",
    "exact": True,
    "limit": 5,
    "note": "\x1b[38;2;255;0;0mRED\x1b[0m",
}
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
        send({"jsonrpc": "2.0", "method": "item/started", "params": {
            "threadId": native_id, "turnId": turn_id,
            "item": {"type": "mcpToolCall", "id": "call-input", "server": "probe", "tool": "scan",
                     "status": "inProgress", "arguments": ARGS}}})
        time.sleep(0.4)
        send({"jsonrpc": "2.0", "method": "item/completed", "params": {
            "threadId": native_id, "turnId": turn_id,
            "item": {"type": "mcpToolCall", "id": "call-input", "server": "probe", "tool": "scan",
                     "status": "completed", "arguments": ARGS, "result": {"content": []}}}})
        time.sleep(30)
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def find_text(screen: Screen, needle: str) -> tuple[int, int] | None:
    for y, row in enumerate(screen.lines()):
        x = row.find(needle)
        if x >= 0:
            return x, y
    return None


def find_cell(screen: Screen, row_needle: str, cell_needle: str) -> tuple[int, int] | None:
    for y, row in enumerate(screen.lines()):
        if row_needle not in row or "│" not in row:
            continue
        x = row.find(cell_needle)
        if x >= 0:
            return x, y
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    home = Path(tempfile.mkdtemp(prefix="baton-input-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-input-repo-"))
    fake_bin = Path(tempfile.mkdtemp(prefix="baton-input-bin-"))
    evidence = Path(args.evidence_dir) / f"tool-input-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, object] = {"binary": binary_identity(binary)}
    passed = False
    try:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX)
        agent.chmod(0o755)
        codex = fake_bin / "codex"
        codex.write_text("#!/bin/sh\nexec " + repr(sys.executable) + " " + repr(str(agent)) + " \"$@\"\n")
        codex.chmod(0o755)
        setup_env = os.environ.copy()
        setup_env["BATON_HOME"] = str(home)
        setup_env["PATH"] = f"{fake_bin}{os.pathsep}{setup_env.get('PATH', '')}"
        subprocess.run([str(binary), "default", "codex"], env=setup_env, check=True, capture_output=True)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
        (repo / "README.md").write_text("tool input probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            env = os.environ.copy()
            env["BATON_HOME"] = str(home)
            env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
            env["TERM"] = "xterm-256color"
            env["COLORTERM"] = "truecolor"
            env.pop("NO_COLOR", None)
            os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], env)
        set_size(master, 80, 36)
        transcript = bytearray()
        screen = Screen(80, 36)
        offset = 0
        decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

        def read_screen() -> str:
            nonlocal offset
            if offset < len(transcript):
                screen.feed(decoder.decode(bytes(transcript[offset:]), final=False))
                offset = len(transcript)
            return "\n".join(screen.lines())

        def wait(predicate, timeout: float) -> bool:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.01, transcript)
                read_screen()
                if predicate():
                    return True
            return False

        assert wait(lambda: find_text(screen, "Ask anything") is not None, 20), "composer missing"
        for character in "hi":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        collapsed = wait(lambda: find_text(screen, "probe/scan") is not None, args.timeout)
        collapsed_text = read_screen()
        (evidence / "screen-collapsed.txt").write_text(collapsed_text)
        rows = [line for line in screen.lines() if "probe/scan" in line]
        checks["collapsed row visible"] = collapsed
        checks["collapsed row is one line"] = len(rows) == 1
        checks["collapsed hides table"] = "Argument" not in collapsed_text and "\u253c" not in collapsed_text

        os.write(master, b"\x14")
        expanded = wait(lambda: "Argument" in read_screen() and "\u253c" in read_screen(), args.timeout)
        read_screen()
        text = read_screen()
        (evidence / "screen-expanded.txt").write_text(text)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        checks["expanded table grid"] = expanded
        checks["expanded names arguments"] = all(
            value in text for value in ("command", "exact", "limit", "note")
        )
        checks["expanded values"] = all(value in text for value in ("echo hi", "5", "true", "RED"))
        location = find_cell(screen, "limit", "5")
        fg = screen.cell_fg(location[0], location[1]) if location else None
        checks["number is warning color"] = fg == (251, 191, 36)
        checks["number color"] = list(fg) if isinstance(fg, tuple) else fg
        location = find_cell(screen, "exact", "true")
        fg = screen.cell_fg(location[0], location[1]) if location else None
        checks["boolean is secondary color"] = fg == (196, 181, 253)
        checks["boolean color"] = list(fg) if isinstance(fg, tuple) else fg
        location = find_cell(screen, "note", "RED")
        fg = screen.cell_fg(location[0], location[1]) if location else None
        checks["red is rgb red"] = fg == (255, 0, 0)
        checks["red cell color"] = list(fg) if isinstance(fg, tuple) else fg
        passed = all(
            checks[key] is True
            for key in (
                "collapsed row visible",
                "collapsed row is one line",
                "collapsed hides table",
                "expanded table grid",
                "expanded names arguments",
                "expanded values",
                "number is warning color",
                "boolean is secondary color",
                "red is rgb red",
            )
        )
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

    checks["passed"] = passed
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path(args.evidence_dir) / "tool-input-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
