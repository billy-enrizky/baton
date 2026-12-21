#!/usr/bin/env python3
"""Prove a bare `/term` starts macOS zsh as a login shell."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

MARKER = "from-zprofile"


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        probe.pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--shell", default="/bin/zsh")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    shell = Path(args.shell)
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    if not shell.is_file():
        print(f"missing shell: {shell}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-login-shell-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    (home / ".zprofile").write_text(f"export BATON_LOGIN_PROBE={MARKER}\n")
    evidence = Path(args.evidence_dir) / f"login-shell-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update(
        {
            "BATON_HOME": str(home),
            "HOME": str(home),
            "ZDOTDIR": str(home),
            "SHELL": str(shell),
            "TERM": "xterm-256color",
        }
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(binary), [str(binary)], env)
    transcript = bytearray()
    checks = {}
    error = None
    try:
        probe.set_size(master, args.width, args.height)
        checks["composer"] = probe.wait_for(
            master, "Ask anything", args.timeout, transcript
        )
        probe.pump(master, 3.0, transcript)
        os.write(master, b"/term\r")
        time.sleep(1.5)
        probe.pump(master, 1.0, transcript)
        os.write(master, b"echo $BATON_LOGIN_PROBE\r")
        checks["login profile marker"] = wait_for_screen(
            master, MARKER, 6.0, transcript, args.width, args.height
        )
        os.write(master, b"\x07")
        probe.pump(master, 0.5, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        checks["clean exit"] = probe.reap(pid, 5) == 0
    except Exception as failure:  # noqa: BLE001
        error = str(failure)
    finally:
        try:
            os.close(master)
        except OSError:
            pass
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        shutil.rmtree(root, ignore_errors=True)
    passed = error is None and all(checks.values()) and len(checks) == 3
    summary = {
        "checks": checks,
        "error": error,
        "binary": probe.binary_identity(binary),
        "shell": str(shell),
        "passed": passed,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "login-shell-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
