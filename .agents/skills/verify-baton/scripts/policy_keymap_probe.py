#!/usr/bin/env python3
"""Prove a machine policy locks the keymap in the real TUI.

The policy locks the keymap and moves the command palette to ctrl+x. The user
config asks for ctrl+z, which the lock must ignore. The probe presses ctrl+z
and ctrl+k and requires no palette, presses ctrl+x and requires the palette,
opens `/keymap` and checks the policy binding and the lock header, presses
Enter and requires the refusal notice, then checks that config.json was not
rewritten. No model turn is spent and the real store is untouched.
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

    root = Path(tempfile.mkdtemp(prefix="baton-policy-keymap-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"policy-keymap-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    policy = root / "policy.json"
    policy.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "organization": "Example Corp",
                "limits": {
                    "keymap": {
                        "locked": True,
                        "bindings": {"command_palette": "ctrl+x"},
                    }
                },
            }
        )
        + "\n"
    )
    config = home / "config.json"
    config.write_text('{"keymap":{"command_palette":"ctrl+z"}}\n')
    (evidence / "policy.json").write_text(policy.read_text())
    (evidence / "config-before.json").write_text(config.read_text())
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
    result_ok = False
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
        if not wait_for_screen(
            master,
            "Example Corp policy locks the keymap",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the startup notice did not name the locked keymap")

        # The user config asks for ctrl+z, which the lock must ignore.
        os.write(master, b"\x1a")
        pump(master, 0.6, transcript)
        if "palette |" in screen_text(args.width, args.height, transcript):
            raise RuntimeError("ctrl+z from the ignored user config opened the palette")

        # The default ctrl+k must no longer open the palette either.
        os.write(master, b"\x0b")
        pump(master, 0.6, transcript)
        if "palette |" in screen_text(args.width, args.height, transcript):
            raise RuntimeError("the default ctrl+k still opened the palette")

        # The policy binding must open it.
        os.write(master, b"\x18")
        if not wait_for_screen(
            master, "palette |", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the policy ctrl+x binding did not open the palette")
        (evidence / "screen-palette.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)

        os.write(master, b"/keymap\r")
        if not wait_for_screen(
            master,
            "locked by Example Corp",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the keymap picker does not show the lock")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-keymap.txt").write_text(text + "\n")
        if "open the command palette | ctrl+x" not in text:
            raise RuntimeError("the picker does not show the policy binding")
        if "ctrl+z" in text:
            raise RuntimeError("the ignored user binding reached the picker")
        if "enter rebind" in text:
            raise RuntimeError("the locked picker still offers a rebind")

        os.write(master, b"\r")
        if not wait_for_screen(
            master,
            "Example Corp policy locks the keymap; rebinding is not available",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the rebind refusal did not name the policy")
        text = screen_text(args.width, args.height, transcript)
        (evidence / "screen-refused.txt").write_text(text + "\n")
        if "keymap |" not in text:
            raise RuntimeError("the keymap picker closed after a locked rebind")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the composer did not return after the picker closed")
        if config.read_text() != '{"keymap":{"command_palette":"ctrl+z"}}\n':
            raise RuntimeError("the locked keymap rewrote config.json")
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
        (evidence / "config-after.json").write_text(config.read_text())
        result_ok = passed and exit_code == 0 and error is None
        summary = {
            "passed": result_ok,
            "binary": binary_identity(binary),
            "exit_code": exit_code,
            "error": error,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        if summary["passed"]:
            # Remove only this probe's temp root: files first, then directories
            # deepest first, so no recursive delete helper is needed.
            entries = sorted(
                (entry for entry in root.rglob("*")), key=lambda entry: len(entry.parts), reverse=True
            )
            for entry in entries:
                if entry.is_file() or entry.is_symlink():
                    entry.unlink()
                elif entry.is_dir():
                    entry.rmdir()
            root.rmdir()
    return 0 if result_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
