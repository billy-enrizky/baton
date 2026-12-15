#!/usr/bin/env python3
"""Prove the composer readline keys through the real TUI."""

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
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    wait_for,
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-readline-"))
    home = root / "home"
    work = root / "work"
    home.mkdir(parents=True, exist_ok=True)
    work.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    screen_text = ""

    def read_screen() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def type_text(text: str) -> None:
        for character in text:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)

    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 1.0, transcript)
        type_text("alpha beta gamma")
        pump(master, 0.2, transcript)
        os.write(master, b"\x01")
        type_text("X")
        pump(master, 0.2, transcript)
        checks["ctrl+a line start"] = "Xalpha beta gamma" in read_screen()

        os.write(master, b"\x15")
        pump(master, 0.2, transcript)
        checks["ctrl+u clears"] = "Xalpha" not in read_screen()

        type_text("alpha beta gamma")
        os.write(master, b"\x17")
        pump(master, 0.2, transcript)
        text = read_screen()
        checks["ctrl+w deletes word"] = "gamma" not in text and "alpha beta" in text

        os.write(master, b"\x1bb")
        type_text("Y")
        pump(master, 0.2, transcript)
        checks["alt+b goes to the word start"] = "alpha Ybeta" in read_screen()

        os.write(master, b"\x15")
        pump(master, 0.2, transcript)
        checks["ctrl+u clears again"] = "alpha" not in read_screen()
        screen_text = read_screen()
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / f"composer-readline-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text + "\n")
    summary = {
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary["checks"]))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
