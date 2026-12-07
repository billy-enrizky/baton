#!/usr/bin/env python3
"""Prove a burst of input paints in a bounded number of frames.

The TUI is started with BATON_DEBUG_FRAMES=1. The probe writes a burst of key
events, waits for the composer to settle, exits, and reads the frame and event
counters from stderr. A coalescing loop paints the burst in far fewer frames
than events; the pre-coalescing loop painted once per event.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import re
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

COUNTER = re.compile(r"baton frames=(\d+) events=(\d+)")


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--events", type=int, default=200)
    parser.add_argument("--max-frames", type=int, default=32)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-input-frame-"))
    home = root / "home"
    work = root / "work"
    home.mkdir()
    work.mkdir()
    evidence = Path(args.evidence_dir).resolve() / f"input-frame-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_DEBUG_FRAMES"] = "1"
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                return True
        return False

    passed = False
    error = None
    frames = None
    events = None
    try:
        if not wait_for("Ask anything", args.timeout):
            raise RuntimeError("the composer did not appear")
        time.sleep(0.5)
        os.write(master, b"a" * args.events)
        pump(master, 0.5, transcript)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(text + "\n")
        if "a" * min(20, args.events) not in text:
            raise RuntimeError("the burst did not reach the composer")
        os.write(master, b"\x03")
        pump(master, 0.1, transcript)
        os.write(master, b"\x03")
        pump(master, 0.3, transcript)
        exit_code = reap(pid, 5)
        decoded = bytes(transcript).decode("utf-8", "replace")
        match = COUNTER.search(decoded)
        if match is None:
            raise RuntimeError("the frame counter was not printed")
        frames = int(match.group(1))
        events = int(match.group(2))
        if events < args.events:
            raise RuntimeError(f"only {events} events reached the loop")
        if frames > args.max_frames:
            raise RuntimeError(
                f"the burst painted in {frames} frames, above the {args.max_frames} bound"
            )
        passed = exit_code == 0
        if not passed:
            raise RuntimeError(f"Baton exited with {exit_code}")
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        (evidence / "screen-failed.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.2, transcript)
        except OSError:
            pass
        reap(pid, 5)
    finally:
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and error is None,
            "frames": frames,
            "events": events,
            "max_frames": args.max_frames,
            "error": error,
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        for path in sorted(root.rglob("*"), key=lambda p: len(p.parts), reverse=True):
            if path.is_file() or path.is_symlink():
                path.unlink()
            elif path.is_dir():
                path.rmdir()
        root.rmdir()
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
