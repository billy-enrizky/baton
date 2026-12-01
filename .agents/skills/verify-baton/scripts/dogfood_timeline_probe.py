#!/usr/bin/env python3
"""Dogfood probe: type a real prompt and record when each TUI state appears.

The complaint this measures: a sent message, the spinner, and the harness tool
line must appear within a frame or two of pressing Enter. This probe samples
the parsed screen every 200 ms, records the first instant each milestone text
appears, and keeps every distinct frame so a human can read what the user saw.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import pty
import select
import signal
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, reap, set_size  # noqa: E402


def read_ready(fd: int, budget: float) -> bytes:
    out = bytearray()
    deadline = time.monotonic() + budget
    while time.monotonic() < deadline:
        r, _, _ = select.select([fd], [], [], 0.05)
        if fd in r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            out.extend(chunk)
    return bytes(out)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--prompt", required=True)
    parser.add_argument("--home", required=True)
    parser.add_argument("--cwd", required=True)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--ready", default="Ask anything")
    parser.add_argument("--warmup", type=float, default=3.0)
    parser.add_argument("--observe", type=float, default=60.0)
    parser.add_argument("--interval", type=float, default=0.2)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--arg", action="append", default=[])
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir) / f"dogfood-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(args.cwd)
        env = os.environ.copy()
        env["BATON_HOME"] = args.home
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary), *args.arg], env)

    set_size(master, args.width, args.height)
    buffer = bytearray()
    try:
        started = time.monotonic()
        while args.ready.encode() not in bytes(buffer):
            if time.monotonic() - started > 15:
                raise RuntimeError(f"TUI did not show {args.ready!r}")
            buffer.extend(read_ready(master, 0.1))
        time.sleep(args.warmup)
        buffer.extend(read_ready(master, 0.05))

        base = len(buffer)
        sent_at = time.monotonic()
        os.write(master, f"{args.prompt}\r".encode())

        samples: list[dict] = []
        frames: list[dict] = []
        last_text = ""
        confirmed = False
        deadline = sent_at + args.observe
        while time.monotonic() < deadline:
            chunk = read_ready(master, args.interval)
            if chunk:
                buffer.extend(chunk)
            if not confirmed and b"message not sent" in bytes(buffer[base:]):
                # A dirty source holds the first Enter on purpose. A real user
                # confirms with Enter, which keeps the orchestrate mode.
                os.write(master, b"\r")
                confirmed = True
                buffer.extend(read_ready(master, 0.1))
            elapsed = time.monotonic() - sent_at
            screen = Screen(args.width, args.height)
            # Feed the whole stream, not just the post-Enter slice: the parser
            # needs the cursor position and modes the startup sequence set.
            screen.feed(bytes(buffer).decode("utf-8", "replace"))
            text = "\n".join(screen.lines())
            samples.append({"t": round(elapsed, 3), "bytes": len(buffer) - base})
            if text != last_text:
                frames.append({"t": round(elapsed, 3), "screen": text})
                last_text = text
            if "Ask anything" in text and elapsed > 3 and "running" not in text:
                # idle composer is back; keep sampling a little for late rows
                pass

        # quit
        os.write(master, b"\x03")
        time.sleep(0.2)
        os.write(master, b"/quit\r")
        exit_code = reap(pid, 5.0)
    finally:
        try:
            os.close(master)
        except OSError:
            pass

    (evidence / "timeline.json").write_text(
        json.dumps(
            {
                "binary": binary_identity(binary),
                "prompt": args.prompt,
                "home": args.home,
                "cwd": args.cwd,
                "exit_code": exit_code,
                "samples": samples,
                "frames": frames,
            },
            indent=1,
        )
        + "\n"
    )
    if frames:
        (evidence / "last-screen.txt").write_text(frames[-1]["screen"] + "\n")
    print(f"exit={exit_code} frames={len(frames)} evidence={evidence}")
    return 0 if exit_code == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
