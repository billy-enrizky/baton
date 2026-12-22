#!/usr/bin/env python3
"""Prove tool output wraps at the terminal width and reflows on resize."""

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

WORDS = [f"out-{index:02d}" for index in range(1, 25)]
CMD_WORDS = [f"cmd-{index:02d}" for index in range(1, 25)]
OUTPUT = " ".join(WORDS) + " OUT-WRAP-END"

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

COMMAND = "printf 'SEED'"
OUTPUT = "OUTPUT_PLACEHOLDER"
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
            "item": {"type": "commandExecution", "id": "call-1", "command": COMMAND, "status": "inProgress"}}})
        time.sleep(0.4)
        send({"jsonrpc": "2.0", "method": "item/completed", "params": {
            "threadId": native_id, "turnId": turn_id,
            "item": {"type": "commandExecution", "id": "call-1", "command": COMMAND,
                     "status": "completed", "exitCode": 0, "aggregatedOutput": OUTPUT}}})
        time.sleep(60)
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def find_text(screen: Screen, needle: str) -> tuple[int, int] | None:
    for y, row in enumerate(screen.lines()):
        x = row.find(needle)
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
    home = Path(tempfile.mkdtemp(prefix="baton-wrap-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-wrap-repo-"))
    fake_bin = Path(tempfile.mkdtemp(prefix="baton-wrap-bin-"))
    evidence = Path(args.evidence_dir) / f"tool-wrap-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, object] = {"binary": binary_identity(binary)}
    passed = False
    pid = 0
    master = -1
    try:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX.replace("OUTPUT_PLACEHOLDER", OUTPUT).replace("SEED", " ".join(CMD_WORDS)))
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
        (repo / "README.md").write_text("wrap probe\n")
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
        width, height = 100, 50
        set_size(master, width, height)
        transcript = bytearray()
        offset = 0
        screen = Screen(width, height)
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
                pump(master, 0.02, transcript)
                read_screen()
                if predicate():
                    return True
            return False

        def resize(new_width: int) -> None:
            nonlocal screen, offset, width
            width = new_width
            set_size(master, new_width, height)
            screen = Screen(new_width, height)
            offset = 0
            transcript.clear()
            read_screen()

        assert wait(lambda: find_text(screen, "Ask anything") is not None, 20), "composer missing"
        for character in "hi":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        assert wait(lambda: any("shell" in line and "✓" in line for line in screen.lines()), args.timeout), "tool row"
        collapsed_text = read_screen()
        shell_line = next((line for line in screen.lines() if "shell" in line), "")
        checks["collapsed row visible"] = bool(shell_line)
        checks["collapsed row is one line"] = shell_line.count("shell") == 1 and "\u2026" in shell_line
        checks["collapsed hides output"] = "out-01" not in collapsed_text and "OUT-WRAP-END" not in collapsed_text
        (evidence / "collapsed-100.txt").write_text(collapsed_text)

        os.write(master, b"\x14")
        assert wait(lambda: find_text(screen, "OUT-WRAP-END") is not None, args.timeout), "expanded output"
        wide_text = read_screen()
        wide_first = find_text(screen, "out-01")
        wide_last = find_text(screen, "OUT-WRAP-END")
        wide_span = (wide_last[1] - wide_first[1]) if wide_first and wide_last else -1
        checks["expanded shows first word"] = wide_first is not None
        checks["expanded shows last word"] = wide_last is not None
        checks["wide output wraps across rows"] = wide_span >= 1
        (evidence / "expanded-100.txt").write_text(wide_text)

        resize(48)
        assert wait(lambda: find_text(screen, "OUT-WRAP-END") is not None, args.timeout), "narrow reflow"
        narrow_text = read_screen()
        narrow_first = find_text(screen, "out-01")
        narrow_last = find_text(screen, "OUT-WRAP-END")
        narrow_span = (narrow_last[1] - narrow_first[1]) if narrow_first and narrow_last else -1
        checks["narrow keeps first word"] = narrow_first is not None
        checks["narrow keeps last word"] = narrow_last is not None
        checks["narrow reflows to more rows"] = narrow_span > wide_span
        checks["no line exceeds narrow width"] = all(
            len(line.rstrip()) <= 48 for line in narrow_text.splitlines()
        )
        (evidence / "expanded-48.txt").write_text(narrow_text)

        resize(120)
        assert wait(lambda: find_text(screen, "OUT-WRAP-END") is not None, args.timeout), "wide reflow"
        back_text = read_screen()
        back_first = find_text(screen, "out-01")
        back_last = find_text(screen, "OUT-WRAP-END")
        back_span = (back_last[1] - back_first[1]) if back_first and back_last else -1
        checks["wide keeps first word"] = back_first is not None
        checks["wide keeps last word"] = back_last is not None
        checks["wide reflows to fewer rows"] = back_span < narrow_span
        checks["no line exceeds wide width"] = all(
            len(line.rstrip()) <= 120 for line in back_text.splitlines()
        )
        (evidence / "expanded-120.txt").write_text(back_text)

        passed = all(
            checks[key] is True
            for key in (
                "collapsed row visible",
                "collapsed row is one line",
                "collapsed hides output",
                "expanded shows first word",
                "expanded shows last word",
                "wide output wraps across rows",
                "narrow keeps first word",
                "narrow keeps last word",
                "narrow reflows to more rows",
                "no line exceeds narrow width",
                "wide keeps first word",
                "wide keeps last word",
                "wide reflows to fewer rows",
                "no line exceeds wide width",
            )
        )
    finally:
        if master >= 0:
            try:
                os.write(master, b"\x03")
                time.sleep(0.2)
            except OSError:
                pass
        if pid:
            reap(pid, 5)
        for path in (home, repo, fake_bin):
            shutil.rmtree(path, ignore_errors=True)

    checks["passed"] = passed
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    print(json.dumps(checks))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
