#!/usr/bin/env python3
"""Prove `/limits` names the in-harness usage command when a live read is absent."""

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
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / ".agents/skills/verify-baton/scripts"))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_GROK = '''#!/bin/sh
if [ "$1" = "--version" ]; then
    echo "grok 0.0.0"
    exit 0
fi
exit 0
'''


def write_fake_grok(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "grok"
    path.write_text(FAKE_GROK)
    path.chmod(0o755)
    return path


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        text = screen_text(transcript, width, height)
        if needle in text:
            return text
        time.sleep(0.05)
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-limits-guidance-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"limits-guidance-{int(time.time())}"
    for directory in (home, workdir, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    write_fake_grok(fake_bin)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "grok", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    for key in ("XAI_API_KEY", "GROK_API_KEY"):
        env.pop(key, None)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    reaped = False
    passed = False
    error = None
    try:
        if wait_for_screen(master, "Ask anything", args.timeout, args.width, args.height, transcript) is None:
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/limits\r")
        report = wait_for_screen(
            master,
            "run /usage inside grok",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        if report is None:
            raise RuntimeError("the Grok usage guidance did not render")
        if "no rate-limit data yet" not in report:
            raise RuntimeError("the report did not name the missing snapshot")
        if "run /usage inside Claude Code" not in report:
            raise RuntimeError("the report did not name the Claude usage command")
        (evidence / "limits-guidance-screen.txt").write_text(report + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        reaped = True
        passed = exit_code == 0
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
            except Exception:  # noqa: BLE001
                try:
                    os.kill(pid, 9)
                except OSError:
                    pass
        try:
            os.close(master)
        except OSError:
            pass

    result = {
        "passed": passed and error is None,
        "exit_code": exit_code,
        "error": error,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
