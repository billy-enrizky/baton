#!/usr/bin/env python3
"""Prove a composer draft caret stays with its tab in the real TUI."""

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


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def screen_text(width: int, height: int, transcript: bytearray) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def send(fd: int, data: bytes, transcript: bytearray, settle: float = 0.25) -> None:
    os.write(fd, data)
    pump(fd, settle, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-composer-draft-caret-"))
    home = root / "home"
    workdir = root / "work"
    evidence = Path(args.evidence_dir) / f"composer-draft-caret-{unique_suffix()}"
    for path in (home, workdir, evidence):
        path.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_TEST_NO_AUTO_IMPORT="1",
        TERM="xterm-256color",
        NO_COLOR="1",
    )

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    exit_code = None
    reaped = False
    passed = False
    error = None
    quick_timeout = min(args.timeout, 5.0)
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        send(master, b"/new second\r", transcript, 0.3)
        if not wait_for_screen(
            master, "2:second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("/new did not open the second tab")

        send(master, b"bravo two", transcript, 0.2)
        send(master, b"\x1b[D\x1b[D", transcript, 0.2)

        send(master, b"\x1b1", transcript, 0.25)
        if not wait_for_screen(
            master, "opened New thread", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("Alt+1 did not switch to the first tab")
        text = screen_text(args.width, args.height, transcript)
        checks["the first tab starts without the second draft"] = "bravo two" not in text
        if not checks["the first tab starts without the second draft"]:
            raise RuntimeError("the second tab's draft leaked into the first tab")
        (evidence / "screen-first-tab-empty.txt").write_text(text + "\n")

        send(master, b"alpha one", transcript, 0.2)
        send(master, b"\x1b[D\x1b[D\x1b[D\x1b[D", transcript, 0.2)

        send(master, b"\x1b2", transcript, 0.25)
        if not wait_for_screen(
            master, "opened second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("Alt+2 did not switch to the second tab")
        text = screen_text(args.width, args.height, transcript)
        checks["the second draft is restored"] = "bravo two" in text
        if not checks["the second draft is restored"]:
            raise RuntimeError("the second tab did not restore its draft")
        (evidence / "screen-second-tab-restored.txt").write_text(text + "\n")

        send(master, b"Z", transcript, 0.2)
        if not wait_for_screen(
            master, "bravo tZwo", quick_timeout, args.width, args.height, transcript
        ):
            raise RuntimeError(
                "the restored second draft did not put the caret before w: "
                + screen_text(args.width, args.height, transcript)
            )
        text = screen_text(args.width, args.height, transcript)
        checks["the second tab keeps its caret"] = "bravo twoZ" not in text
        if not checks["the second tab keeps its caret"]:
            raise RuntimeError("the second tab restored the caret at the end")
        (evidence / "screen-second-tab-caret.txt").write_text(text + "\n")

        send(master, b"\x1b1", transcript, 0.25)
        if not wait_for_screen(
            master, "opened New thread", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("Alt+1 did not return to the first tab")
        text = screen_text(args.width, args.height, transcript)
        checks["the first draft is restored"] = "alpha one" in text
        checks["the restored first tab drops the other draft"] = "bravo tZwo" not in text
        if not checks["the first draft is restored"]:
            raise RuntimeError("the first tab did not restore its draft")
        if not checks["the restored first tab drops the other draft"]:
            raise RuntimeError("the second draft remained on the first tab")
        (evidence / "screen-first-tab-restored.txt").write_text(text + "\n")

        send(master, b"Q", transcript, 0.2)
        if not wait_for_screen(
            master, "alphaQ one", quick_timeout, args.width, args.height, transcript
        ):
            raise RuntimeError(
                "the restored first draft did not put the caret before the space: "
                + screen_text(args.width, args.height, transcript)
            )
        text = screen_text(args.width, args.height, transcript)
        checks["the first tab keeps its caret"] = "alpha oneQ" not in text
        if not checks["the first tab keeps its caret"]:
            raise RuntimeError("the first tab restored the caret at the end")
        (evidence / "screen-first-tab-caret.txt").write_text(text + "\n")

        send(master, b"\x15", transcript, 0.2)
        send(master, b"/quit\r", transcript, 0.5)
        exit_code = reap(pid, 5)
        reaped = True
        passed = exit_code == 0 and all(checks.values())
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        if not reaped:
            try:
                os.write(master, b"\x1b/quit\r")
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "transcript.raw").write_bytes(transcript)
        (evidence / "final-screen.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": checks,
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
