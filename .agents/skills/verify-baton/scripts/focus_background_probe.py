#!/usr/bin/env python3
"""Prove a focus gain re-detects the terminal background after an idle pause.

The startup query is answered white, so the first frame is light. A focus gain
must not probe while the user is typing: a key right after focus cancels the
recheck. A second focus with no input must send OSC 11 after the idle pause,
and a black answer must repaint the frame in the dark palette.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

QUERY = b"\x1b]11;?"
DARK_TEXT = b"38;2;229;231;235"
LIGHT_TEXT = b"38;2;31;41;55"


def drain(master, transcript: bytearray, seconds: float) -> bytes:
    start = len(transcript)
    deadline = time.time() + seconds
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        time.sleep(0.005)
    return bytes(transcript[start:])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-focus-background-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence = Path(args.evidence_dir) / f"focus-background-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)

    probe.set_size(master, 100, 30)
    transcript = bytearray()
    checks = []
    reboot = 0
    try:
        deadline = time.time() + 10
        answered = 0
        while time.time() < deadline and b"Ask anything" not in transcript:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
                if answered == 0 and QUERY in transcript:
                    os.write(master, b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\")
                    answered = 1
            time.sleep(0.005)
        start = bytes(transcript)
        (evidence / "startup.raw").write_bytes(start)
        checks.append(
            {
                "name": "startup_white_paints_light",
                "pass": b"Ask anything" in transcript and LIGHT_TEXT in start,
            }
        )

        # Focus, then type at once: no probe may run.
        os.write(master, b"\x1b[I")
        early = drain(master, transcript, 0.2)
        os.write(master, b"a")
        after_typing = drain(master, transcript, 1.2)
        checks.append(
            {
                "name": "typing_cancels_the_recheck",
                "pass": QUERY not in early and QUERY not in after_typing,
            }
        )
        (evidence / "typing.raw").write_bytes(bytes(transcript))

        # Focus and stay idle: the probe runs, and black repaints dark.
        os.write(master, b"\x1b[I")
        marker = len(transcript)
        seen = False
        deadline = time.time() + 3
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
                if QUERY in transcript[marker:]:
                    os.write(master, b"\x1b]11;rgb:0000/0000/0000\x1b\\")
                    seen = True
                    break
            time.sleep(0.005)
        fresh = drain(master, transcript, 0.8)
        (evidence / "recheck.raw").write_bytes(bytes(transcript[marker:]))
        checks.append({"name": "idle_focus_sends_the_query", "pass": seen})
        checks.append(
            {
                "name": "black_answer_repaints_dark",
                "pass": DARK_TEXT in fresh and LIGHT_TEXT not in fresh,
            }
        )
    finally:
        try:
            os.write(master, b"/quit\r")
        except OSError:
            pass
        time.sleep(0.2)
        try:
            os.close(master)
        except OSError:
            pass
        reboot = os.waitpid(pid, os.WNOHANG)[0]
        if not reboot:
            try:
                os.kill(pid, 9)
            except ProcessLookupError:
                pass

    failed = [check for check in checks if not check["pass"]]
    summary = {
        "binary": str(binary),
        "binary_identity": probe.binary_identity(binary),
        "checks": checks,
        "passed": not failed,
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
