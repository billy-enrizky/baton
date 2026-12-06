#!/usr/bin/env python3
"""Prove a machine policy caps the permission mode in the real TUI.

A policy file caps the mode at `default`. The probe opens `/mode`, checks the
managed markers, tries `acceptEdits`, and confirms the change is refused and
the picker stays open. It then selects `plan`, which is below the cap, and
confirms the mode changes. No model turn is spent.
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

    root = Path(tempfile.mkdtemp(prefix="baton-policy-cap-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"policy-cap-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    policy = root / "policy.json"
    policy.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "organization": "Example Corp",
                "supportUrl": "https://it.example.com/baton",
                "limits": {"maxPermissionMode": "default"},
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
        pump(master, 1.0, transcript)
        if not wait_for_screen(
            master,
            "Example Corp policy caps permission mode at default",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the startup notice did not name the policy cap")
        os.write(master, b"/mode\r")
        if not wait_for_screen(
            master, "managed cap default", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the picker does not mark the capped modes")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-picker.txt").write_text(text + "\n")
        if "Example Corp policy caps at default" not in text:
            raise RuntimeError("the picker header does not name the policy cap")
        if "acceptEdits | managed cap default" not in text:
            raise RuntimeError("acceptEdits is not marked as capped")
        if "bypassPermissions | managed cap default" not in text:
            raise RuntimeError("bypassPermissions is not marked as capped")

        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master,
            "Example Corp policy caps permission mode at default; acceptEdits is not available",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the refused change did not name the cap")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-refused.txt").write_text(text + "\n")
        if "permission mode |" not in text:
            raise RuntimeError("the picker closed after a refused change")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/mode\r")
        pump(master, 0.3, transcript)
        for _ in range(3):
            os.write(master, b"\x1b[B")
            pump(master, 0.1, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "permission mode: plan", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("plan did not apply under the cap")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-plan.txt").write_text(text + "\n")
        if "plan" not in text:
            raise RuntimeError("the plan mode is not visible")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        if pid is not None and master is not None:
            try:
                if passed:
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
