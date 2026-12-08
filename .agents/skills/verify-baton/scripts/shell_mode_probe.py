#!/usr/bin/env python3
"""Prove Terminal mode is visible and its result persists in the current thread."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

MARKER = "SHELL_MODE_OK"
COMMAND = f"printf {MARKER}"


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


def thread_count(home: Path) -> int | None:
    path = home / "baton.sqlite"
    if not path.exists():
        return 0
    try:
        connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        try:
            return int(connection.execute("SELECT count(*) FROM threads").fetchone()[0])
        finally:
            connection.close()
    except sqlite3.Error:
        return None


def terminal_rows(home: Path) -> list[tuple[str, str]] | None:
    path = home / "baton.sqlite"
    if not path.exists():
        return []
    try:
        connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        try:
            return list(
                connection.execute(
                    "SELECT role, text FROM messages WHERE role IN ('shell', 'shell-output') ORDER BY id"
                )
            )
        finally:
            connection.close()
    except sqlite3.Error:
        return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-shell-mode-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    (workdir / "README.md").write_text("terminal mode probe\n")

    evidence = Path(args.evidence_dir) / f"shell-mode-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    before = None
    after = None
    stored = None
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        before = thread_count(home)
        for character in f"!{COMMAND}":
            os.write(master, character.encode())
            pump(master, 0.02, transcript)
        checks.append(("terminal mode visible", wait_for_screen(master, "Terminal mode", args.timeout, transcript, args.width, args.height)))
        typed = screen_text(transcript, args.width, args.height)
        (evidence / "typed-screen.txt").write_text(typed)
        checks.append(("thread named", "orchestrate thread" in typed or "single thread" in typed))
        checks.append(
            (
                "status names terminal mode",
                any(line.startswith("terminal") for line in typed.splitlines()),
            )
        )
        checks.append(("duplicate banner absent", "one thread | every harness" not in typed))
        os.write(master, b"\r")
        checks.append(("terminal header", wait_for_screen(master, "Terminal", args.timeout, transcript, args.width, args.height)))
        checks.append(("orchestrator thread block", wait_for_screen(master, "• Terminal | orchestrate thread", args.timeout, transcript, args.width, args.height)))
        checks.append(("shell prompt visible", wait_for_screen(master, f"$ {COMMAND}", args.timeout, transcript, args.width, args.height)))
        checks.append(("output visible", wait_for_screen(master, f"│ {MARKER}", args.timeout, transcript, args.width, args.height)))
        checks.append(("exit status visible", wait_for_screen(master, "✓ exit 0", args.timeout, transcript, args.width, args.height)))
        after = thread_count(home)
        checks.append(("same thread count", before is not None and after is not None and before == after))
        stored = terminal_rows(home)
        checks.append(("stored command", stored is not None and [row[0] for row in stored] == ["shell", "shell-output"] and stored[0][1] == COMMAND))
        checks.append(("stored output", stored is not None and MARKER in stored[1][1]))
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
        "threads_before": before,
        "threads_after": after,
        "terminal_rows": stored,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "shell-mode-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
