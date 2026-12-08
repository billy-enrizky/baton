#!/usr/bin/env python3
"""Prove an unknown slash command is offered to the live harness."""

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

COMMAND = "/harness-only finish the task"
REPLY = "HARNESS_COMMAND_OK"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_PROBE_LOG")
reply = "HARNESS_COMMAND_OK"
for line in sys.stdin:
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(line)
    print(json.dumps({
        "type": "stream_event",
        "session_id": "harness-command-claude",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "harness-command-claude",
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
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-harness-command-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("harness command probe\n")
    log = root / "claude.log"

    evidence = Path(args.evidence_dir) / f"harness-command-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["BATON_PROBE_LOG"] = str(log)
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
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        for character in COMMAND:
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "unknown command opens the confirmation",
                wait_for_screen(master, "unknown Baton command /harness-only", args.timeout, transcript, args.width, args.height),
            )
        )
        checks.append(
            (
                "confirmation names the choices",
                "enter: send it to the harness" in screen_text(transcript, args.width, args.height),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "confirmed command reaches the harness",
                wait_for_screen(master, REPLY, args.timeout, transcript, args.width, args.height),
            )
        )
        time.sleep(0.5)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        checks.append(("raw command appears in the transcript", COMMAND in rendered))
        checks.append(("reply appears once", rendered.count(REPLY) == 1))
        checks.append(("confirmation closed", "unknown Baton command" not in rendered))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    harness_log = log.read_text() if log.exists() else ""
    checks.append(("harness received the raw command", COMMAND in harness_log))
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    (evidence / "claude.log").write_text(harness_log)
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "harness-command-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
