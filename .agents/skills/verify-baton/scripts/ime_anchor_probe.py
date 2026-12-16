#!/usr/bin/env python3
"""Prove the hidden cursor parks on the composer caret.

Type two characters, then read the last cursor move in the transcript. It
must target the cell right after the typed text on the composer row, which is
where an IME candidate window should appear.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import re
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

MOVE_TO = re.compile(rb"\x1b\[(\d+);(\d+)H")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-ime-anchor-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)

    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    checks = []
    try:
        deadline = time.time() + 10
        while time.time() < deadline and b"Ask anything" not in transcript:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.005)
        for char in (b"h", b"i"):
            os.write(master, char)
            time.sleep(0.15)
        probe.pump(master, 0.5, transcript)
        (evidence := Path(args.evidence_dir) / f"ime-anchor-{probe.unique_suffix()}").mkdir(
            parents=True, exist_ok=True
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        screen = probe.Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        lines = screen.lines()
        composer_row = None
        composer_col = None
        for index, line in enumerate(lines):
            if "│hi" in line:
                composer_row = index
                composer_col = line.index("│hi") + len("│hi")
                break
        moves = MOVE_TO.findall(bytes(transcript))
        last = moves[-1] if moves else None
        parked = None
        if last and composer_row is not None:
            parked = (int(last[0]) - 1, int(last[1]) - 1)
        checks.append({"name": "composer_text_visible", "pass": composer_row is not None})
        checks.append(
            {
                "name": "last_move_targets_the_caret",
                "pass": parked is not None
                and parked[0] == composer_row
                and parked[1] == composer_col,
            }
        )
        summary = {
            "binary": str(binary),
            "binary_identity": probe.binary_identity(binary),
            "composer": {"row": composer_row, "col": composer_col},
            "last_move": parked,
            "checks": checks,
            "passed": all(check["pass"] for check in checks),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        return 0 if summary["passed"] else 1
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
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass


if __name__ == "__main__":
    sys.exit(main())
