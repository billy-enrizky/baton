#!/usr/bin/env python3
"""Prove the files picker previews the selected file before Enter."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

ALPHA = "ALPHA_PREVIEW_MARKER"
BETA = "BETA_PREVIEW_MARKER"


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


def type_keys(master, keys: str, transcript) -> None:
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.03, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-files-preview-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    (project / "alpha.txt").write_text(f"{ALPHA}\nsecond alpha line\n")
    (project / "beta.txt").write_text(f"{BETA}\nsecond beta line\n")

    evidence = Path(args.evidence_dir) / f"files-preview-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/preview", transcript)
        os.write(master, b"\r")
        checks.append(("picker opens", wait_for_screen(master, "files |", args.timeout, transcript, args.width, args.height)))
        first = wait_for_screen(master, ALPHA, args.timeout, transcript, args.width, args.height) or wait_for_screen(
            master, BETA, args.timeout, transcript, args.width, args.height
        )
        checks.append(("preview visible before enter", first))
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("manual preview still named", "ctrl+p preview" in screen))
        checks.append(("preview header shows a line count", " lines" in screen))
        seen_alpha = ALPHA in screen
        (evidence / "first-screen.txt").write_text(screen)

        os.write(master, b"\x1b[B")
        other = BETA if seen_alpha else ALPHA
        checks.append(("next selection previews its file", wait_for_screen(master, other, args.timeout, transcript, args.width, args.height)))
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("first marker replaced", (ALPHA if seen_alpha else BETA) not in screen))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "files-preview-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
