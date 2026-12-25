#!/usr/bin/env python3
"""Prove the read-only file preview and its file-picker entry in the real TUI."""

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

COMMAND = "/preview README.md"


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


def store_counts(home: Path) -> tuple[int | None, int | None]:
    path = home / "baton.sqlite"
    if not path.exists():
        return 0, 0
    try:
        connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        try:
            threads = int(connection.execute("SELECT count(*) FROM threads").fetchone()[0])
            messages = int(connection.execute("SELECT count(*) FROM messages").fetchone()[0])
            return threads, messages
        finally:
            connection.close()
    except sqlite3.Error:
        return None, None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-file-preview-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    (workdir / "README.md").write_text(
        "\n".join(f"line {number}" for number in range(1, 81)) + "\n"
    )

    evidence = Path(args.evidence_dir) / f"file-preview-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    before = None
    after = None
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        before = store_counts(home)
        for character in COMMAND:
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        opened_at = time.perf_counter()
        header_visible = wait_for_screen(master, "file preview", args.timeout, transcript, args.width, args.height)
        preview_open_ms = round((time.perf_counter() - opened_at) * 1000, 1)
        checks.append(("preview header", header_visible))
        checks.append(("preview opens", preview_open_ms < 1000))
        checks.append(("preview path", wait_for_screen(master, "README.md", args.timeout, transcript, args.width, args.height)))
        checks.append(("line numbers", wait_for_screen(master, "1 │ line 1", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b[6~")
        checks.append(("page down scrolls", wait_for_screen(master, "16 │ line 16", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b[F")
        checks.append(("end reaches the last line", wait_for_screen(master, "80 │ line 80", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        checks.append(("escape returns to chat", wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height)))
        checks.append(("preview header is gone", "↑↓ scroll" not in screen_text(transcript, args.width, args.height)))
        for character in "/files":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("files picker", wait_for_screen(master, "files", args.timeout, transcript, args.width, args.height)))
        checks.append(("files row", wait_for_screen(master, "README.md", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x10")
        checks.append(("picker preview", wait_for_screen(master, "file preview", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        checks.append(("picker preview closes", wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height)))
        after = store_counts(home)
        checks.append(("same thread count", before is not None and after is not None and before[0] == after[0]))
        checks.append(("same message count", before is not None and after is not None and before[1] == after[1]))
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
        "threads_before": before[0] if before else None,
        "threads_after": after[0] if after else None,
        "messages_before": before[1] if before else None,
        "messages_after": after[1] if after else None,
        "preview_open_ms": preview_open_ms,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "file-preview-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
