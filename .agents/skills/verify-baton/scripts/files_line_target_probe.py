#!/usr/bin/env python3
"""Prove /files and /preview keep the line of a compiler location past a trailing colon."""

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

APP_LINES = 80
GO_LINES = 80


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


def type_text(master, text: str, transcript) -> None:
    for character in text:
        os.write(master, character.encode())
        pump(master, 0.01, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-files-line-"))
    home = root / "home"
    project = root / "project"
    (project / "src").mkdir(parents=True)
    home.mkdir()
    (project / "src" / "app.py").write_text(
        "\n".join(f"value = {number}" for number in range(1, APP_LINES + 1)) + "\n"
    )
    (project / "main.go").write_text(
        "\n".join(f"// line {number}" for number in range(1, GO_LINES + 1)) + "\n"
    )

    evidence = Path(args.evidence_dir) / f"files-line-target-{int(time.time())}-{os.getpid()}"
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

        type_text(master, "/files src/app.py:12:", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "picker opens on a trailing colon",
                wait_for_screen(
                    master,
                    'files matching "src/app.py"',
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "picker finds the file before the colon",
                wait_for_screen(
                    master, "❯ src/app.py", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        checks.append(
            (
                "picker shows the parsed line",
                wait_for_screen(
                    master, "| line 12 | 1", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        # The view-transition guard ignores Enter for a second after the picker opens.
        pump(master, 1.3, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "enter inserts the line target",
                wait_for_screen(
                    master,
                    "inserted src/app.py:12",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("composer keeps path and line", "src/app.py:12 " in screen))
        (evidence / "files-trailing-colon.txt").write_text(screen)
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape clears the composer",
                wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height),
            )
        )

        type_text(master, "/files main.go:12:5:", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "column location finds the file",
                wait_for_screen(
                    master,
                    'files matching "main.go" | line 12 | 1',
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 1.3, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "column is dropped and the line kept",
                wait_for_screen(
                    master, "inserted main.go:12", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("column not inserted", "main.go:12:5" not in screen))
        (evidence / "files-column.txt").write_text(screen)
        os.write(master, b"\x1b")
        wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height)

        type_text(master, "/preview src/app.py:12:", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "preview opens on a trailing colon",
                wait_for_screen(master, "file preview", args.timeout, transcript, args.width, args.height),
            )
        )
        checks.append(
            (
                "preview starts at the requested line",
                wait_for_screen(
                    master, "12-44/80 lines", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("preview marks the requested line", "12 │ value = 12" in screen))
        checks.append(("preview scrolled past line 1", "│    1 │ value = 1 " not in screen))
        (evidence / "preview-line.txt").write_text(screen_text(transcript, args.width, args.height))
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
    latest = Path(args.evidence_dir) / "files-line-target-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
