#!/usr/bin/env python3
"""Prove an external project import asks once and remembers a decline."""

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
from tui_probe import Screen, pump, reap, set_size, wait_for  # noqa: E402


def screen_lines(transcript: bytearray, width: int, height: int) -> list[str]:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return [line.rstrip() for line in parsed.lines()]


def select_row(
    master: int, transcript: bytearray, width: int, height: int, needle: str
) -> bool:
    for _ in range(30):
        if any(
            needle in line and "❯" in line
            for line in screen_lines(transcript, width, height)
        ):
            return True
        os.write(master, b"\x1b[B")
        pump(master, 0.25, transcript)
    return False


def select_external(master: int, transcript: bytearray, width: int, height: int) -> bool:
    return select_row(master, transcript, width, height, "outside.md")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-memory-approval-"))
    home = root / "home"
    project = root / "project"
    claude = home / "claude"
    codex = home / "codex"
    for path in (home, project, claude, codex):
        path.mkdir(parents=True, exist_ok=True)
    (project / "CLAUDE.md").write_text("@../outside.md\n")
    (root / "outside.md").write_text("# Outside\n\nexternal fixture\n")
    (claude / "CLAUDE.md").write_text("@rules/style.md\n")
    (claude / "rules").mkdir()
    (claude / "rules" / "style.md").write_text("# Style\n\nuser fixture\n")
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude),
        CODEX_HOME=str(codex),
        TERM="xterm-256color",
        NO_COLOR="1",
        VISUAL="true",
    )
    env.pop("EDITOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 2.0, transcript)
        os.write(master, b"/memory\r")
        pump(master, 2.0, transcript)
        checks["selected"] = select_external(master, transcript, args.width, args.height)
        pump(master, 0.5, transcript)
        checks["external marker"] = any(
            "external" in line
            for line in screen_lines(transcript, args.width, args.height)
        )
        os.write(master, b"\r")
        pump(master, 1.0, transcript)
        checks["confirm shown"] = any(
            "External memory import" in line
            for line in screen_lines(transcript, args.width, args.height)
        )
        os.write(master, b"n")
        pump(master, 1.0, transcript)
        checks["decline saved"] = any(
            "declined" in line
            for line in screen_lines(transcript, args.width, args.height)
        )
        os.write(master, b"\x1b")
        pump(master, 0.5, transcript)
        os.write(master, b"/memory\r")
        pump(master, 2.0, transcript)
        checks["reselect"] = select_external(master, transcript, args.width, args.height)
        os.write(master, b"\r")
        pump(master, 1.0, transcript)
        lines = screen_lines(transcript, args.width, args.height)
        checks["no second question"] = not any("External memory import" in line for line in lines)
        checks["declined remembered"] = any("declined" in line for line in lines)
        os.write(master, b"\x1b")
        pump(master, 0.5, transcript)
        os.write(master, b"/memory\r")
        pump(master, 2.0, transcript)
        checks["user import selected"] = select_row(
            master, transcript, args.width, args.height, "style.md"
        )
        os.write(master, b"\r")
        pump(master, 1.0, transcript)
        checks["user import no question"] = not any(
            "External memory import" in line
            for line in screen_lines(transcript, args.width, args.height)
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"memory-import-approval-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(
            "\n".join(screen_lines(transcript, args.width, args.height)) + "\n"
        )
        summary = {
            "checks": checks,
            "passed": all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
