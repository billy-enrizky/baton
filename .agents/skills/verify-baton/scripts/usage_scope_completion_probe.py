#!/usr/bin/env python3
"""Prove `/usage all ` completes to a grouping that keeps the all scope."""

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

OFFERED = "/usage all day"
DROPPED = "❯ /usage day"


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

    root = Path(tempfile.mkdtemp(prefix="baton-usage-scope-"))
    home = root / "home"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"usage-scope-completion-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("usage scope completion probe\n")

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

    def pump_until(predicate, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if predicate(read_screen()):
                return True
            time.sleep(0.002)
        return False

    summary: dict[str, object] = {"provenance": binary_identity(binary)}
    passed = False
    error = None
    try:
        if not pump_until(lambda text: "Ask anything" in text, args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        for character in "/usage all ":
            os.write(master, character.encode())
            time.sleep(0.005)
        if not pump_until(lambda text: OFFERED in text, args.timeout):
            raise RuntimeError(f"the completion did not offer {OFFERED}")
        screen_before_tab = read_screen()
        if DROPPED in screen_before_tab:
            raise RuntimeError("the completion row still drops the all scope")
        os.write(master, b"\t")

        def completed(text: str) -> bool:
            # Tab replaces the pending row with the completed line, so the
            # suggestion list closes and the composer holds the whole command.
            if "enter runs it" not in text:
                return False
            return any(
                line.strip().lstrip("│").strip().startswith("/usage all day")
                for line in text.splitlines()
            )

        if not pump_until(completed, args.timeout):
            raise RuntimeError("tab did not put the all scope in the composer")
        summary["offered"] = OFFERED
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
        (Path(args.evidence_dir) / "usage-scope-completion-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
