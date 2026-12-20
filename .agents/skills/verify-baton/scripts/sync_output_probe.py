#!/usr/bin/env python3
"""Prove a synchronized-output frame is held until its terminator.

The terminal pane runs a shell that opens a DECSET 2026 frame, prints one
line, waits, then prints another line and closes the frame. The real TUI
must not show the first line while the frame is open, and must show both
lines once it closes. Zero network and zero key.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FIRST = "SYNC-HELLO"
SECOND = "SYNC-WORLD"


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-sync-output-"))
    home = root / "home"
    workdir = root / "work"
    evidence = Path(args.evidence_dir) / f"sync-output-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    held = False
    passed = False
    error = None
    exit_code = None
    try:
        if not wait_for(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/term /bin/sh\r")
        pump(master, 1.0, transcript)
        os.write(
            master,
            (
                "a=SYNC; printf '\\033[?2026h%s-HELLO\\n' \"$a\"; sleep 2; "
                "printf '%s-WORLD\\n\\033[?2026l' \"$a\"\n"
            ).encode(),
        )
        # The open frame must stay off screen for a window well inside the
        # child's two-second hold.
        deadline = time.time() + 1.2
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.05)
        held_text = screen_text(transcript, args.width, args.height)
        (evidence / "sync-held.txt").write_text(held_text + "\n")
        if FIRST in held_text:
            raise RuntimeError("the open frame rendered before its terminator")
        held = True
        if not wait_for(
            master, SECOND, args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the closed frame never rendered")
        pump(master, 0.4, transcript)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "sync-released.txt").write_text(text + "\n")
        if FIRST not in text:
            raise RuntimeError("the first line was lost")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"\x07")
            pump(master, 0.3, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "held_first_line": held,
            "binary": binary_identity(binary),
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
