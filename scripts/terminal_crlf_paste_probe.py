#!/usr/bin/env python3
"""Prove a bracketed terminal paste delivers LF, not CRLF, to the child."""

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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / ".agents/skills/verify-baton/scripts"))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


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


def wait_for_compact(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in "".join(screen_text(transcript, width, height).split()):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-terminal-crlf-"))
    home = root / "home"
    workdir = root / "work"
    home.mkdir()
    workdir.mkdir()
    (home / "config.json").write_text(json.dumps({"terminal": {"shell": "/bin/sh"}}) + "\n")
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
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
                wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height),
            )
        )
        os.write(master, b"/term\r")
        pump(master, 1.0, transcript)
        os.write(master, b"stty raw -echo; head -c 4 | od -An -t x1\r")
        pump(master, 0.8, transcript)
        checks.append(
            (
                "terminal open",
                "stty raw" in screen_text(transcript, args.width, args.height),
            )
        )
        os.write(master, b"\x1b[200~a\r\nb\r\n\x1b[201~")
        checks.append(
            (
                "child received LF only",
                wait_for_compact(master, "610a620a", args.timeout, transcript, args.width, args.height),
            )
        )
        set_size(master, args.width, args.height)
        pump(master, 0.4, transcript)
        screen = screen_text(transcript, args.width, args.height)
        compact = "".join(screen.split())
        checks.append(("redraw keeps byte output", "610a620a" in compact))
        checks.append(("no carriage return byte", "0d" not in compact))
        evidence = Path(args.evidence_dir) / f"terminal-crlf-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        try:
            os.write(master, b"\x07")
            pump(master, 0.3, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.6, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
    summary = {
        "passed": all(ok for _, ok in checks) and exit_code == 0,
        "binary": binary_identity(binary),
        "exit_code": exit_code,
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
