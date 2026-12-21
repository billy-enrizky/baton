#!/usr/bin/env python3
"""Prove /memory lists an existing settings file and opens it in the editor."""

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
    for _ in range(40):
        if any(
            needle in line and "❯" in line
            for line in screen_lines(transcript, width, height)
        ):
            return True
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-memory-settings-"))
    home = root / "home"
    project = root / "project"
    claude = home / "claude"
    codex = home / "codex"
    for path in (home, project, claude, codex):
        path.mkdir(parents=True, exist_ok=True)
    settings = claude / "settings.json"
    settings.write_text('{"autoMemoryEnabled": true}\n')
    editor_out = root / "editor-target.txt"
    editor = root / "editor.sh"
    editor.write_text(
        "#!/bin/sh\nprintf '%s' \"$1\" > \"$BATON_PROBE_EDITOR_OUT\"\n"
    )
    editor.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude),
        CODEX_HOME=str(codex),
        BATON_PROBE_EDITOR_OUT=str(editor_out),
        TERM="xterm-256color",
        NO_COLOR="1",
        VISUAL=str(editor),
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
        os.write(master, b"/memory --settings\r")
        pump(master, 2.0, transcript)
        checks["settings row preselected"] = any(
            "User settings" in line and "❯" in line
            for line in screen_lines(transcript, args.width, args.height)
        )
        checks["row selected"] = select_row(
            master, transcript, args.width, args.height, "User settings"
        )
        checks["settings section"] = b"Memory settings" in bytes(transcript)
        os.write(master, b"\r")
        opened = ""
        for _ in range(30):
            pump(master, 0.2, transcript)
            if editor_out.exists():
                opened = editor_out.read_text().strip()
                if opened:
                    break
        checks["settings opened"] = opened == str(settings)
        # Startup turns Win32 input reporting off and every editor handoff
        # repeats it, so the transcript carries the off escape twice.
        checks["win32 input reporting disabled"] = (
            bytes(transcript).count(b"\x1b[?9001l") >= 2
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
        evidence = Path(args.evidence_dir) / f"memory-settings-{int(time.time())}"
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
