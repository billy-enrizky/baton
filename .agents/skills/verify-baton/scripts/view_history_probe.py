#!/usr/bin/env python3
"""Prove Alt+Left/Alt+Right walk the visited threads in the real TUI.

Three tabs are opened, walked back and forward with the arrow and h/l
bindings, then a new visit after going back drops the forward history, a
closed tab is forgotten, and an open picker blocks navigation until it closes.
Zero network and zero key.
"""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

ALT_LEFT = b"\x1b[1;3D"
ALT_RIGHT = b"\x1b[1;3C"
ALT_H = b"\x1bh"
ALT_L = b"\x1bl"


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(width, height, transcript):
            return True
        time.sleep(0.05)
    return False


def screen_text(width: int, height: int, transcript: bytearray) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-view-history-"))
    home = root / "home"
    workdir = root / "work"
    evidence = Path(args.evidence_dir) / f"view-history-{unique_suffix()}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"/new second\r")
        if not wait_for_screen(
            master, "2:second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("/new second did not open the second tab")
        os.write(master, b"/new third\r")
        if not wait_for_screen(
            master, "3:third", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("/new third did not open the third tab")
        pump(master, 0.4, transcript)
        (evidence / "three-tabs.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )

        os.write(master, ALT_LEFT)
        checks.append(
            (
                "alt-left goes back to the previous draft tab",
                wait_for_screen(
                    master, "opened second", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_LEFT)
        checks.append(
            (
                "alt-left goes back to the stored first thread",
                wait_for_screen(
                    master, "opened New thread", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_LEFT)
        checks.append(
            (
                "alt-left at the start reports no earlier view",
                wait_for_screen(
                    master, "no earlier view", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        (evidence / "no-earlier.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )

        os.write(master, ALT_RIGHT)
        checks.append(
            (
                "alt-right goes forward to the second tab",
                wait_for_screen(
                    master, "opened second", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_RIGHT)
        checks.append(
            (
                "alt-right goes forward to the third tab",
                wait_for_screen(
                    master, "opened third", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_RIGHT)
        checks.append(
            (
                "alt-right at the end reports no later view",
                wait_for_screen(
                    master, "no later view", args.timeout, args.width, args.height, transcript
                ),
            )
        )

        os.write(master, ALT_H)
        checks.append(
            (
                "alt-h goes back",
                wait_for_screen(
                    master, "opened second", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_L)
        checks.append(
            (
                "alt-l goes forward",
                wait_for_screen(
                    master, "opened third", args.timeout, args.width, args.height, transcript
                ),
            )
        )

        os.write(master, b"\t")
        checks.append(
            (
                "a tab cycle records a visit",
                wait_for_screen(
                    master, "opened New thread", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_LEFT)
        checks.append(
            (
                "alt-left returns from a tab-cycle visit",
                wait_for_screen(
                    master, "opened third", args.timeout, args.width, args.height, transcript
                ),
            )
        )

        os.write(master, ALT_LEFT)
        if not wait_for_screen(
            master, "opened second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("alt-left did not return to the second tab")
        os.write(master, b"\x1b1")
        checks.append(
            (
                "alt-1 opens the first tab after going back",
                wait_for_screen(
                    master, "opened New thread", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_RIGHT)
        checks.append(
            (
                "a new visit after going back clears the forward history",
                wait_for_screen(
                    master, "no later view", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        (evidence / "forward-cleared.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )

        os.write(master, ALT_LEFT)
        if not wait_for_screen(
            master, "opened second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("alt-left did not reach the second tab before closing it")
        os.write(master, b"/tab close\r")
        checks.append(
            (
                "closing a tab names the closed thread",
                wait_for_screen(
                    master, "closed second", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_RIGHT)
        checks.append(
            (
                "a closed tab is dropped from the forward history",
                wait_for_screen(
                    master, "no later view", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_LEFT)
        checks.append(
            (
                "alt-left skips the closed tab",
                wait_for_screen(
                    master, "opened New thread", args.timeout, args.width, args.height, transcript
                ),
            )
        )
        os.write(master, ALT_RIGHT)
        if not wait_for_screen(
            master, "opened third", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("alt-right did not return to the third tab")

        os.write(master, b"/help all\r")
        if not wait_for_screen(
            master, "esc close", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("/help all did not open the help overlay")
        pump(master, 0.3, transcript)
        os.write(master, ALT_LEFT)
        pump(master, 0.4, transcript)
        os.write(master, ALT_LEFT)
        pump(master, 0.4, transcript)
        help_screen = screen_text(args.width, args.height, transcript)
        (evidence / "picker-blocks-navigation.txt").write_text(help_screen + "\n")
        checks.append(
            (
                "an open picker blocks back navigation",
                "opened New thread" not in help_screen
                and "no earlier view" not in help_screen,
            )
        )
        os.write(master, b"\x1b")
        pump(master, 0.4, transcript)
        os.write(master, ALT_LEFT)
        checks.append(
            (
                "back navigation resumes after the picker closes",
                wait_for_screen(
                    master, "opened New thread", args.timeout, args.width, args.height, transcript
                ),
            )
        )

        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "transcript.raw").write_bytes(transcript)
        failed = [name for name, ok in checks if not ok]
        passed = error is None and exit_code == 0 and not failed
        if error is None and failed:
            error = "failed checks: " + ", ".join(failed)
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
