#!/usr/bin/env python3
"""Prove /files and /preview split quick-open line targets the way Orca quick open does.

Covers the ASCII and en dash location shapes, the en dash input, the fixed line
target syntax, and the literal-file and preview reload behavior.
"""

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
NOTE_LINES = 20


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


def run_files_picker(
    master,
    transcript,
    args,
    command,
    wanted,
    unwanted,
    inserted,
    evidence,
    name,
    checks,
    cleared=None,
):
    type_text(master, command, transcript)
    os.write(master, b"\r")
    for label, needle in wanted:
        checks.append(
            (
                label,
                wait_for_screen(
                    master, needle, args.timeout, transcript, args.width, args.height
                ),
            )
        )
    screen = screen_text(transcript, args.width, args.height)
    if cleared is not None:
        os.write(master, b"\x7f")
        pump(master, 0.3, transcript)
        screen = screen_text(transcript, args.width, args.height)
        for label, needle, expected in cleared:
            checks.append((label, (needle in screen) is expected))
        (evidence / f"{name}-cleared.txt").write_text(screen)
    (evidence / f"{name}-picker.txt").write_text(screen)
    for label, needle in unwanted:
        checks.append((label, needle not in screen))
    # The view-transition guard ignores Enter for a second after the picker opens.
    pump(master, 1.3, transcript)
    os.write(master, b"\r")
    checks.append(
        (
            f"{name}: enter inserts",
            wait_for_screen(
                master,
                f"inserted {inserted}",
                args.timeout,
                transcript,
                args.width,
                args.height,
            ),
        )
    )
    screen = screen_text(transcript, args.width, args.height)
    checks.append((f"{name}: composer keeps the target", f"{inserted} " in screen))
    (evidence / f"{name}.txt").write_text(screen)
    os.write(master, b"\x1b")
    checks.append(
        (
            f"{name}: escape clears the composer",
            wait_for_screen(
                master, "Ask anything", args.timeout, transcript, args.width, args.height
            ),
        )
    )


def run_preview_reload(
    master,
    transcript,
    args,
    command,
    wanted,
    reload_wanted,
    reload_unwanted,
    evidence,
    name,
    checks,
):
    type_text(master, command, transcript)
    os.write(master, b"\r")
    for label, needle in wanted:
        checks.append(
            (
                label,
                wait_for_screen(
                    master, needle, args.timeout, transcript, args.width, args.height
                ),
            )
        )
    os.write(master, b"r")
    for label, needle in reload_wanted:
        checks.append(
            (
                label,
                wait_for_screen(
                    master, needle, args.timeout, transcript, args.width, args.height
                ),
            )
        )
    pump(master, 0.3, transcript)
    screen = screen_text(transcript, args.width, args.height)
    (evidence / f"{name}-reload.txt").write_text(screen)
    for label, needle in reload_unwanted:
        checks.append((label, needle not in screen))
    os.write(master, b"\x1b")
    checks.append(
        (
            f"{name}: escape closes the preview",
            wait_for_screen(
                master, "Ask anything", args.timeout, transcript, args.width, args.height
            ),
        )
    )


def run_preview(master, transcript, args, command, wanted, unwanted, evidence, name, checks):
    type_text(master, command, transcript)
    os.write(master, b"\r")
    for label, needle in wanted:
        checks.append(
            (
                label,
                wait_for_screen(
                    master, needle, args.timeout, transcript, args.width, args.height
                ),
            )
        )
    screen = screen_text(transcript, args.width, args.height)
    for label, needle in unwanted:
        checks.append((label, needle not in screen))
    (evidence / f"{name}.txt").write_text(screen)
    os.write(master, b"\x1b")
    checks.append(
        (
            f"{name}: escape closes the preview",
            wait_for_screen(
                master, "Ask anything", args.timeout, transcript, args.width, args.height
            ),
        )
    )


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
    (project / "notes").write_text(
        "\n".join(f"WRONG_FILE_MARKER {number}" for number in range(1, NOTE_LINES + 1))
        + "\n"
    )
    (project / "notes#L12").write_text(
        "LITERAL_NOTES_MARKER\n"
        + "\n".join(f"literal line {number}" for number in range(2, NOTE_LINES + 1))
        + "\n"
    )
    (project / "notes.txt").write_text(
        "\n".join(f"plain note {number}" for number in range(1, NOTE_LINES + 1)) + "\n"
    )
    (project / "reload").write_text(
        "\n".join(f"WRONG_FILE_MARKER {number}" for number in range(1, NOTE_LINES + 1))
        + "\n"
    )
    (project / "reload:12").write_text(
        "LITERAL_COLON_MARKER\n"
        + "\n".join(f"colon line {number}" for number in range(2, NOTE_LINES + 1))
        + "\n"
    )
    (project / "notes:12#L3").write_text(
        "LITERAL_ESCAPED_MARKER\n"
        + "\n".join(f"escaped line {number}" for number in range(2, NOTE_LINES + 1))
        + "\n"
    )
    (project / "foo(3,5).md").write_text(
        "PAREN_MARKER\n"
        + "\n".join(f"paren line {number}" for number in range(2, NOTE_LINES + 1))
        + "\n"
    )
    (project / "src" / "foo.rs").write_text(
        "\n".join(f"// foo line {number}" for number in range(1, NOTE_LINES + 1)) + "\n"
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
        assert wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ), "composer"

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py:12:",
            [
                ("picker opens on a trailing colon", 'files matching "src/app.py"'),
                ("picker finds the file before the colon", "❯ src/app.py"),
                ("picker shows the parsed line", "| line 12 | 1"),
            ],
            [],
            "src/app.py:12",
            evidence,
            "trailing-colon",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files main.go:12:5:",
            [
                ("column location finds the file", 'files matching "main.go" | line 12 | 1'),
            ],
            [("column is dropped", "main.go:12:5")],
            "main.go:12",
            evidence,
            "column",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py#L12:",
            [
                ("hash location finds the file", 'files matching "src/app.py" | line 12 | 1'),
                ("hash location selects the file", "❯ src/app.py"),
            ],
            [],
            "src/app.py:12",
            evidence,
            "hash-line",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py:12-20",
            [
                ("range opens at the first line", 'files matching "src/app.py" | line 12 | 1'),
            ],
            [],
            "src/app.py:12",
            evidence,
            "range",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py:12\u201320",
            [
                ("en dash range opens at the first line", 'files matching "src/app.py" | line 12 | 1'),
            ],
            [],
            "src/app.py:12",
            evidence,
            "en-dash-range",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py#L12\u2013L20",
            [
                ("en dash hash range opens at the first line", 'files matching "src/app.py" | line 12 | 1'),
            ],
            [],
            "src/app.py:12",
            evidence,
            "en-dash-hash-range",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py:12:5-18:10",
            [
                (
                    "line:col range opens at the first line",
                    'files matching "src/app.py" | line 12 | 1',
                ),
            ],
            [],
            "src/app.py:12",
            evidence,
            "column-range",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files src/app.py(3,5)",
            [
                (
                    "parenthesized location finds the file",
                    'files matching "src/app.py" | line 3 | 1',
                ),
            ],
            [],
            "src/app.py:3",
            evidence,
            "paren-location",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files notes#L12",
            [
                ("listed name keeps its hash suffix", 'files matching "notes#L12" | 1'),
                ("listed name selects the file", "❯ notes#L12"),
            ],
            [("listed name keeps no line", 'files matching "notes#L12" | line 12')],
            "notes#L12",
            evidence,
            "listed-hash-name",
            checks,
            cleared=[
                ("clearing the query keeps the literal listed file", "❯ notes#L12", True),
                ("clearing the query drops other scan matches", "notes.txt", False),
            ],
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files notes\\:12#L3",
            [
                ("escaped location name keeps the listed file", 'files matching "notes:12#L3" | 1'),
                ("escaped location name selects the literal file", "❯ notes:12#L3"),
            ],
            [("escaped location name keeps no line", 'files matching "notes:12#L3" | line 3')],
            "notes:12#L3",
            evidence,
            "listed-escaped-name",
            checks,
        )

        run_files_picker(
            master,
            transcript,
            args,
            "/files foo(3,5)",
            [
                ("tool location prefers a marked file", 'files matching "foo(3,5)" | 1'),
                ("tool location selects the marked file", "❯ foo(3,5).md"),
            ],
            [("tool location keeps no line", 'files matching "foo(3,5)" | line 3')],
            "foo(3,5).md",
            evidence,
            "listed-paren-name",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview src/app.py:12:",
            [
                ("preview opens on a trailing colon", "file preview"),
                ("preview starts at the requested line", "12-44/80 lines"),
                ("preview marks the requested line", "12 │ value = 12"),
            ],
            [("preview scrolled past line 1", "│    1 │ value = 1 ")],
            evidence,
            "preview-line",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview src/app.py#L12",
            [
                ("hash preview opens", "file preview"),
                ("hash preview starts at line 12", "12-44/80 lines"),
                ("hash preview marks line 12", "12 │ value = 12"),
            ],
            [("hash preview scrolled past line 1", "│    1 │ value = 1 ")],
            evidence,
            "preview-hash",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview src/app.py:12:5-18:10",
            [
                ("range preview starts at the first line", "12-44/80 lines"),
                ("range preview marks line 12", "12 │ value = 12"),
            ],
            [],
            evidence,
            "preview-range",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview src/app.py:12\u201320",
            [
                ("en dash range preview starts at the first line", "12-44/80 lines"),
                ("en dash range preview marks line 12", "12 │ value = 12"),
            ],
            [],
            evidence,
            "preview-en-dash-range",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview src/app.py:12:5\u201318:10",
            [
                ("en dash column range preview starts at the first line", "12-44/80 lines"),
                ("en dash column range preview marks line 12", "12 │ value = 12"),
            ],
            [],
            evidence,
            "preview-en-dash-column-range",
            checks,
        )

        run_preview(
            master,
            transcript,
            args,
            "/preview notes#L12",
            [
                ("literal listed file preview opens", "notes#L12 | 1-20/20 lines"),
                ("literal listed file preview shows its content", "LITERAL_NOTES_MARKER"),
            ],
            [("literal listed file preview does not open the split path", "WRONG_FILE_MARKER")],
            evidence,
            "preview-listed",
            checks,
        )

        run_preview_reload(
            master,
            transcript,
            args,
            "/preview reload:12",
            [
                ("colon listed file preview opens", "reload:12 | 1-20/20 lines"),
                ("colon listed file preview shows its content", "LITERAL_COLON_MARKER"),
            ],
            [
                ("colon listed file reload keeps its name", "reload:12 | 1-20/20 lines"),
                ("colon listed file reload keeps its content", "LITERAL_COLON_MARKER"),
            ],
            [("colon listed file reload does not open the split path", "WRONG_FILE_MARKER")],
            evidence,
            "preview-reload-listed",
            checks,
        )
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
