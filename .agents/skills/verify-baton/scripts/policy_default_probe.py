#!/usr/bin/env python3
"""Prove unlocked policy settings are defaults the user can override.

The policy supplies `single`, an enabled bell, and `skip`, all unlocked. The
probe checks `/settings` shows the defaults without a lock, creates a thread
that uses `single`, changes the default to `orchestrate`, and creates another
thread that uses the user's value. No model turn is spent.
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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=45.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-policy-default-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"policy-default-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    policy = root / "policy.json"
    policy.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "organization": "Example Corp",
                "settings": {
                    "defaultMode": {"value": "single", "locked": False},
                    "notificationsBell": {"value": True, "locked": False},
                    "scheduleMissedRun": {"value": "skip", "locked": False},
                },
                "limits": {},
            }
        )
        + "\n"
    )
    (evidence / "policy.json").write_text(policy.read_text())
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_POLICY_FILE"] = str(policy)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    env["GIT_CONFIG_NOSYSTEM"] = "1"

    pid = None
    master = None
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(work)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, args.width, args.height)
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")

        os.write(master, b"/settings\r")
        if not wait_for_screen(
            master,
            "default session mode: single",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the unlocked default mode is not applied")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-defaults.txt").write_text(text + "\n")
        if "locked by" in text:
            raise RuntimeError("an unlocked setting was marked as locked")
        for row in (
            "notifications bell: on",
            "schedule missed run: skip",
        ):
            if row not in text:
                raise RuntimeError(f"unlocked default row missing: {row}")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/new\r")
        pump(master, 0.3, transcript)
        os.write(master, b"/status\r")
        if not wait_for_screen(
            master, "session: single", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the first new thread did not use the unlocked default")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-first-status.txt").write_text(text + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/settings\r")
        if not wait_for_screen(
            master, "settings |", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("settings did not reopen")
        os.write(master, b"\x1b[D")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master,
            "default session mode set to orchestrate",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the user could not override the unlocked default")
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/new\r")
        pump(master, 0.3, transcript)
        os.write(master, b"/status\r")
        if not wait_for_screen(
            master, "session: orchestrate", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the second new thread did not use the user override")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-second-status.txt").write_text(text + "\n")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        if pid is not None and master is not None:
            try:
                if passed:
                    os.write(master, b"\x1b")
                    pump(master, 0.3, transcript)
                    os.write(master, b"/quit\r")
                    pump(master, 0.5, transcript)
                else:
                    os.write(master, b"\x03\x03")
                    pump(master, 0.5, transcript)
            except OSError:
                pass
            exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
