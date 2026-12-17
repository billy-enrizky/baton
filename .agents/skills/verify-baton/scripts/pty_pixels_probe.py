#!/usr/bin/env python3
"""Prove the /term pane forwards the host terminal's pixel geometry."""

from __future__ import annotations

import argparse
import json
import os
import pty
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

QUERY = '''import fcntl
import struct
import termios
import time

time.sleep(0.5)
print(struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, b"\\0" * 8)))
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height) -> bool:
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
    parser.add_argument("--pixel-width", type=int, default=1200)
    parser.add_argument("--pixel-height", type=int, default=800)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir).resolve() / f"pty-pixels-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="baton-pty-pixels-"))
    home = root / "home"
    workdir = root / "project"
    for path in (home, workdir):
        path.mkdir()
    (workdir / "query_pixels.py").write_text(QUERY)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        os.execvpe(str(binary), [str(binary), "--yolo"], env)

    set_size(master, args.width, args.height, args.pixel_width, args.pixel_height)
    transcript = bytearray()
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the TUI never became ready")
        os.write(master, b"/term python3 query_pixels.py\r")
        rows = args.height - 2
        cell_width = args.pixel_width // args.width
        cell_height = args.pixel_height // args.height
        expected = (
            rows,
            args.width,
            cell_width * args.width,
            cell_height * rows,
        )
        needle = f"({expected[0]}, {expected[1]}, {expected[2]}, {expected[3]})"
        found = wait_for_screen(
            master, needle, args.timeout, transcript, args.width, args.height
        )
        pump(master, 0.3, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "pty-pixels-screen.txt").write_text(screen + "\n")
        (evidence / "transcript.bin").write_bytes(bytes(transcript))
        checks = [
            ("the child reports the pane size", needle in screen),
            ("the pixel width is not zero", expected[2] > 0 and needle in screen),
            ("the pixel height is not zero", expected[3] > 0 and needle in screen),
        ]
        result = {"binary": binary_identity(binary), **dict(checks)}
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result))
        return 0 if all(flag for _, flag in checks) else 1
    finally:
        os.write(master, b"\x07")
        time.sleep(0.2)
        os.write(master, b"/quit\r")
        reap(pid, 5.0)


if __name__ == "__main__":
    sys.exit(main())
