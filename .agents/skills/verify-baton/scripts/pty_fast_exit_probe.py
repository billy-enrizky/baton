#!/usr/bin/env python3
"""Prove /term renders the output of a command that exits right after writing.

A child that writes and closes its pty slave immediately can lose that output
when no reader is draining the master yet. The real TUI must show the line on
every repeated open, and the summary reports the count.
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

from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height) -> bool:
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
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir).resolve() / f"pty-fast-exit-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="baton-pty-fast-exit-"))
    home = root / "home"
    workdir = root / "project"
    for path in (home, workdir):
        path.mkdir()

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        os.execvpe(str(binary), [str(binary), "--yolo"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    shown = 0
    missed: list[str] = []
    try:
        if not wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the TUI never became ready")
        for round_index in range(args.rounds):
            marker = f"PTYFAST{round_index:02d}"
            os.write(master, f"/term /bin/echo {marker}\r".encode())
            if wait_for(master, marker, args.timeout, transcript, args.width, args.height):
                shown += 1
            else:
                missed.append(marker)
            os.write(master, b"\x07")
            if not wait_for(
                master, "Ask anything", args.timeout, transcript, args.width, args.height
            ):
                raise RuntimeError(f"the composer did not return after {marker}")
            pump(master, 0.1, transcript)
        pump(master, 0.2, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "fast-exit-screen.txt").write_text(screen + "\n", encoding="utf-8")
        (evidence / "transcript.bin").write_bytes(bytes(transcript))
        checks = [
            ("every fast exit rendered its output", shown == args.rounds),
            ("no round was missed", not missed),
        ]
        result = {
            "binary": binary_identity(binary),
            "rounds": args.rounds,
            "shown": shown,
            "missed": missed,
            **{name: flag for name, flag in checks},
        }
        (evidence / "summary.json").write_text(
            json.dumps(result, indent=2) + "\n", encoding="utf-8"
        )
        print(json.dumps(result))
        return 0 if all(flag for _, flag in checks) else 1
    finally:
        try:
            os.write(master, b"\x07")
            time.sleep(0.2)
            os.write(master, b"/quit\r")
        except OSError:
            pass
        reap(pid, 5.0)
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
