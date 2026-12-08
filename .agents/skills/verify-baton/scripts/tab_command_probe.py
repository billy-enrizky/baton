#!/usr/bin/env python3
"""Prove /tab offers choices, moves a tab, and closes one without archiving."""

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
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-tab-command-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    (workdir / "README.md").write_text("tab command probe\n")

    evidence = Path(args.evidence_dir) / f"tab-command-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/tab ", transcript)
        checks.append(("close is offered", wait_for_screen(master, "/tab close", args.timeout, transcript, args.width, args.height)))
        checks.append(("move left is offered", wait_for_screen(master, "/tab move left", args.timeout, transcript, args.width, args.height)))
        checks.append(("move right is offered", wait_for_screen(master, "/tab move right", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)

        type_keys(master, "/new second", transcript)
        os.write(master, b"\r")
        checks.append(("second tab opens", wait_for_screen(master, "2:second", args.timeout, transcript, args.width, args.height)))
        (evidence / "two-tabs.txt").write_text(screen_text(transcript, args.width, args.height))

        type_keys(master, "/tab move left", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "move reorders the strip",
                wait_for_screen(master, "1:second", args.timeout, transcript, args.width, args.height)
                and wait_for_screen(master, "2:New thread", args.timeout, transcript, args.width, args.height),
            )
        )
        (evidence / "moved.txt").write_text(screen_text(transcript, args.width, args.height))

        type_keys(master, "/tab close", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "close keeps the thread",
                wait_for_screen(master, "the thread is still in /threads", args.timeout, transcript, args.width, args.height),
            )
        )
        wait_for_screen(master, "closed second", args.timeout, transcript, args.width, args.height)
        closed_screen = screen_text(transcript, args.width, args.height)
        status = closed_screen.splitlines()[-1] if closed_screen.splitlines() else ""
        checks.append(("close switches to the other tab", "New thread" in status))
        (evidence / "closed.txt").write_text(screen_text(transcript, args.width, args.height))

        type_keys(master, "/tab close", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "closing the last tab starts a new thread",
                wait_for_screen(master, "started a new thread", args.timeout, transcript, args.width, args.height),
            )
        )
        (evidence / "last-closed.txt").write_text(screen_text(transcript, args.width, args.height))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.3)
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
    latest = Path(args.evidence_dir) / "tab-command-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
