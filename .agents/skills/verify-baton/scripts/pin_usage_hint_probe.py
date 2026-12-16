#!/usr/bin/env python3
"""Prove `/pin ` names its arguments and offers its choices in the real TUI."""

from __future__ import annotations

import argparse
import codecs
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
    read_available,
    reap,
    set_size,
    unique_suffix,
)

USAGE = "pin [<id>]"
CHOICE = "move"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-pin-hint-"))
    home = root / "home"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"pin-usage-hint-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("pin usage hint probe\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], os.environ)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                return True
            time.sleep(0.002)
        return False

    summary: dict[str, object] = {"provenance": binary_identity(binary)}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        for character in "/pin ":
            os.write(master, character.encode())
            time.sleep(0.005)
        if not wait_for(USAGE, args.timeout):
            raise RuntimeError(f"/pin did not name its arguments: {USAGE}")
        screen_after_typing = read_screen()
        if CHOICE not in screen_after_typing:
            raise RuntimeError("/pin did not offer its move choice")
        summary["usage"] = USAGE
        summary["choice"] = CHOICE
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary["error"] = error
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        (evidence / "screen.txt").write_text(read_screen() + "\n")
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        time.sleep(0.2)
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "pin-usage-hint-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
