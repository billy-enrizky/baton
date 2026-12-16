#!/usr/bin/env python3
"""Prove a background task can surface Input in the live TUI and then clear."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

REPLY = "background probe done"
FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    print(json.dumps({
        "type": "system",
        "subtype": "background_tasks_changed",
        "session_id": "background-probe",
        "tasks": [
            {
                "task_id": "sign-in",
                "task_type": "local_bash",
                "description": "Sign in at the provider",
            },
            {
                "task_id": "dev-server",
                "task_type": "local_bash",
                "description": "Run the dev server",
            },
        ],
    }), flush=True)
    print(json.dumps({
        "type": "assistant",
        "session_id": "background-probe",
        "message": {
            "content": [{
                "type": "tool_use",
                "id": "wait-1",
                "name": "mcp__t3-code__t3_background_wait",
                "input": {
                    "taskIds": ["sign-in"],
                    "awaited": True,
                    "needsUserAction": True,
                },
            }],
        },
    }), flush=True)
    time.sleep(2.0)
    print(json.dumps({
        "type": "system",
        "subtype": "background_tasks_changed",
        "session_id": "background-probe",
        "tasks": [],
    }), flush=True)
    time.sleep(0.2)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "__REPLY__",
        "session_id": "background-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def read_pid(path: Path) -> int | None:
    try:
        return int(path.read_text().strip())
    except (OSError, ValueError):
        return None


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def wait_for_pid(path: Path, previous: int | None, timeout: float) -> int | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pid = read_pid(path)
        if pid is not None and pid != previous:
            return pid
        time.sleep(0.02)
    return None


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
    root = Path(tempfile.mkdtemp(prefix="baton-background-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE.replace("__REPLY__", REPLY))
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("background probe\n")
    pidfile = root / "keep-awake.pid"
    keep_awake = bin_dir / "keep-awake"
    keep_awake.write_text(
        "#!/bin/sh\n"
        f"echo $$ > {pidfile}\n"
        "exec sleep 30\n"
    )
    keep_awake.chmod(keep_awake.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"background-task-{int(time.time())}"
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
        env["BATON_KEEP_AWAKE_COMMAND"] = str(keep_awake)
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
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        checks.append(("no inhibitor before the turn", read_pid(pidfile) is None))
        for character in "start the background work":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        turn_pid = wait_for_pid(pidfile, None, args.timeout)
        checks.append(("turn inhibitor starts", turn_pid is not None and pid_alive(turn_pid)))
        checks.append(("input row", wait_for_screen(master, "? input needed  Sign in at the provider", args.timeout, transcript, args.width, args.height)))
        checks.append(("command row", wait_for_screen(master, "◌ command  Run the dev server", args.timeout, transcript, args.width, args.height)))
        live = screen_text(transcript, args.width, args.height)
        (evidence / "live-screen.txt").write_text(live)
        checks.append(("status names Input", any("| Input |" in line for line in live.splitlines())))
        checks.append(("composer names the wait", "a background task needs you" in live))
        background_pid = wait_for_pid(pidfile, turn_pid, 2.0)
        checks.append(("background inhibitor starts", background_pid is not None and pid_alive(background_pid)))
        checks.append(("turn completes", wait_for_screen(master, REPLY, args.timeout, transcript, args.width, args.height)))
        time.sleep(0.4)
        pump(master, 0.2, transcript)
        final = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(final)
        checks.append(("input row cleared", "input needed" not in final))
        checks.append(("status Input cleared", not any("| Input |" in line for line in final.splitlines())))
        if background_pid is not None:
            deadline = time.time() + 2.0
            while time.time() < deadline and pid_alive(background_pid):
                time.sleep(0.02)
        checks.append(("background inhibitor released", background_pid is not None and not pid_alive(background_pid)))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "background-task-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
