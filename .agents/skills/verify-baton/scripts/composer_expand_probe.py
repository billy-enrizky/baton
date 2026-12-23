#!/usr/bin/env python3
"""Prove the composer is a separate text box that expands on click.

The compact composer is one input row inside its own border, with the
provider/model/billing line outside that border. A click inside the box makes
it a tall rectangle of six input rows; a click outside or Escape returns it
to the compact box. The probe drives the real TUI through SGR mouse events.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def sgr_mouse(button: int, column: int, row: int, pressed: bool) -> bytes:
    return f"\x1b[<{button};{column + 1};{row + 1}{'M' if pressed else 'm'}".encode()


def launch(binary: Path, home: Path, cwd: Path, width: int, height: int):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, width, height)
    return pid, master


def screen_lines(transcript: bytearray, width: int, height: int) -> list[str]:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return screen.lines()


def box_bounds(lines: list[str]) -> tuple[int, int] | None:
    top = next((i for i, line in enumerate(lines) if line.startswith("┌")), None)
    bottom = next((i for i, line in enumerate(lines) if line.startswith("└")), None)
    if top is None or bottom is None or bottom < top:
        return None
    return top, bottom


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    home = Path(tempfile.mkdtemp(prefix="baton-composer-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-composer-cwd-"))
    evidence = Path(args.evidence_dir) / f"composer-expand-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = launch(binary, home, cwd, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(("composer ready", probe.wait_for(master, "Ask anything", 12.0, transcript)))
        probe.pump(master, 1.0, transcript)
        lines = screen_lines(transcript, args.width, args.height)
        compact = box_bounds(lines)
        checks.append(("compact box present", compact is not None))
        if compact is None:
            raise RuntimeError("no composer box")
        top, bottom = compact
        checks.append(("compact box is three rows", bottom - top + 1 == 3))
        checks.append(
            (
                "meta line is outside the input box",
                any("mode " in line for line in lines[bottom + 1 :]),
            )
        )

        os.write(master, b"hello")
        probe.pump(master, 0.4, transcript)
        typed_lines = screen_lines(transcript, args.width, args.height)
        typed_box = box_bounds(typed_lines)
        if typed_box is None:
            raise RuntimeError("no typed composer box")
        typed_top, _ = typed_box
        draft_row = next(
            (i for i, line in enumerate(typed_lines) if "hello" in line), None
        )
        meta_row = next(
            (i for i, line in enumerate(typed_lines) if "mode " in line), None
        )
        os.write(master, sgr_mouse(0, 5, typed_top + 1, True))
        os.write(master, sgr_mouse(0, 5, typed_top + 1, False))
        probe.pump(master, 0.8, transcript)
        expanded_lines = screen_lines(transcript, args.width, args.height)
        expanded = box_bounds(expanded_lines)
        checks.append(("expanded box present", expanded is not None))
        if expanded is None:
            raise RuntimeError("no expanded composer box")
        etop, ebottom = expanded
        checks.append(("expanded box is eight rows", ebottom - etop + 1 == 8))
        checks.append(
            (
                "typed text survives expansion",
                any("hello" in line for line in expanded_lines[etop + 1 : ebottom]),
            )
        )
        expanded_draft_row = next(
            (i for i, line in enumerate(expanded_lines) if "hello" in line), None
        )
        expanded_meta_row = next(
            (i for i, line in enumerate(expanded_lines) if "mode " in line), None
        )
        checks.append(
            (
                "draft row does not move",
                draft_row is not None and expanded_draft_row == draft_row,
            )
        )
        checks.append(
            (
                "meta row does not move",
                meta_row is not None and expanded_meta_row == meta_row,
            )
        )
        checks.append(
            (
                "meta line stays outside the expanded box",
                any("mode " in line for line in expanded_lines[ebottom + 1 :]),
            )
        )

        os.write(master, sgr_mouse(0, 0, 0, True))
        os.write(master, sgr_mouse(0, 0, 0, False))
        probe.pump(master, 0.8, transcript)
        collapsed_lines = screen_lines(transcript, args.width, args.height)
        collapsed = box_bounds(collapsed_lines)
        checks.append(
            (
                "outside click collapses",
                collapsed is not None and collapsed[1] - collapsed[0] + 1 == 3,
            )
        )

        os.write(master, sgr_mouse(0, 5, collapsed[0] + 1, True))
        os.write(master, sgr_mouse(0, 5, collapsed[0] + 1, False))
        probe.pump(master, 0.6, transcript)
        os.write(master, b"\x1b")
        probe.pump(master, 0.6, transcript)
        escaped_lines = screen_lines(transcript, args.width, args.height)
        escaped = box_bounds(escaped_lines)
        checks.append(
            (
                "escape collapses",
                escaped is not None and escaped[1] - escaped[0] + 1 == 3,
            )
        )
        (evidence / "screen.txt").write_text("\n".join(escaped_lines) + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        try:
            os.write(master, b"\x15")
            probe.pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
        except OSError:
            pass
        probe.pump(master, 0.4, transcript)
        try:
            os.close(master)
        except OSError:
            pass
        exit_code = probe.reap(pid, 5)
        for path in (home, cwd):
            for child in sorted(path.rglob("*"), reverse=True):
                if child.is_file() or child.is_symlink():
                    child.unlink()
                elif child.is_dir():
                    child.rmdir()
            path.rmdir()

    passed = all(ok for _, ok in checks) and exit_code == 0
    summary = {
        "passed": passed,
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
