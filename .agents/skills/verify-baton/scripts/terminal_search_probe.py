#!/usr/bin/env python3
"""Prove scrollback search toggles case and regex in the real terminal pane.

The pane runs a shell that prints sixty mixed-case lines. F6 enters copy
mode, and the probe searches once with each mode: the default-fold match,
an exact-case miss, an invalid expression, and a regular-expression hit.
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
)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def send(fd: int, data: bytes, transcript: bytearray, wait: float = 0.4) -> None:
    os.write(fd, data)
    pump(fd, wait, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-terminal-search-"))
    home = root / "home"
    workdir = root / "work"
    evidence = Path(args.evidence_dir) / f"terminal-search-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    passed = False
    error = None
    exit_code = None
    try:
        if not wait_for(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        send(master, b"/term /bin/sh\r", transcript, 1.0)
        send(
            master,
            b"for i in $(seq 1 60); do echo Line-$i; done\n",
            transcript,
            0.8,
        )
        if not wait_for(
            master, "Line-60", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the shell did not print the scrollback")
        send(master, b"\x1b[17~", transcript, 0.6)

        # Default search folds case, so an uppercase query finds Line-30.
        send(master, b"/" + b"LINE-30" + b"\r", transcript, 0.8)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "search-fold.txt").write_text(text + "\n")
        if "case: insensitive" not in text:
            raise RuntimeError("the default search did not report a folded match")
        if "no match" in text:
            raise RuntimeError("the folded search reported no match")
        if "/LINE-30" not in text:
            raise RuntimeError("the retained query is not shown")

        # Tab turns exact case on; the same query now misses.
        send(master, b"/" + b"LINE-30" + b"\t" + b"\r", transcript, 0.8)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "search-case-sensitive.txt").write_text(text + "\n")
        if "no match" not in text:
            raise RuntimeError("an exact search still matched the folded query")

        # Ctrl+R turns the query into a regular expression; "(" is invalid.
        send(master, b"\x1b", transcript, 0.3)
        send(master, b"/" + b"(" + b"\x12" + b"\r", transcript, 0.8)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "search-invalid-regex.txt").write_text(text + "\n")
        if "invalid regex" not in text:
            raise RuntimeError("an invalid expression was not reported")

        # A valid expression with a range matches the printed lines.
        send(master, b"\x1b", transcript, 0.3)
        send(master, b"/" + b"line-3[0-9]" + b"\x12" + b"\r", transcript, 0.8)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "search-regex.txt").write_text(text + "\n")
        if "regex: on" not in text:
            raise RuntimeError("the regular-expression mode is not shown")
        if "no match" in text or "invalid regex" in text:
            raise RuntimeError("a valid expression did not match")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            send(master, b"\x1b", transcript, 0.2)
            send(master, b"\x07", transcript, 0.3)
            if passed:
                send(master, b"/quit\r", transcript, 0.5)
            else:
                send(master, b"\x03\x03", transcript, 0.5)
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
    raise SystemExit(main())
