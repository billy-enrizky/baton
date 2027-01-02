#!/usr/bin/env python3
"""Prove an imported Claude session shows its context usage before its first turn."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    unique_suffix,
)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    master: int, needle: str, timeout: float, transcript: bytearray, width: int, height: int
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-imported-context-"))
    home = root / "home"
    claude = root / "claude"
    workdir = root / "project"
    home.mkdir()
    (claude / "projects" / "probe").mkdir(parents=True)
    workdir.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=workdir, check=True)
    (workdir / "README.md").write_text("# imported context probe\n")
    subprocess.run(["git", "add", "."], cwd=workdir, check=True)
    subprocess.run(
        ["git", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"],
        cwd=workdir,
        check=True,
    )
    (home / "config.json").write_text(json.dumps({"defaultProvider": "claude"}) + "\n")
    records = [
        {
            "type": "user",
            "sessionId": "context-session-1",
            "cwd": str(workdir),
            "timestamp": "2026-12-01T09:00:00.000Z",
            "aiTitle": "show imported context usage",
            "message": {"role": "user", "content": "first context prompt"},
        },
        {
            "type": "assistant",
            "sessionId": "context-session-1",
            "cwd": str(workdir),
            "timestamp": "2026-12-01T09:00:01.000Z",
            "message": {
                "role": "assistant",
                "content": "context reply text",
                "model": "claude-sonnet-5",
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": None,
                    "cache_read_input_tokens": 300_000,
                    "output_tokens": 500,
                },
            },
        },
    ]
    (claude / "projects" / "probe" / "context-session-1.jsonl").write_text(
        "".join(json.dumps(record) + "\n" for record in records)
    )

    evidence = Path(args.evidence_dir) / f"imported-context-probe-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["CODEX_HOME"] = str(root / "codex-empty")
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    error = None
    exit_code = None
    reaped = False
    passed = False

    def type_text(text: str) -> None:
        for ch in text:
            os.write(master, ch.encode())
            pump(master, 0.02, transcript)

    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the composer did not appear")
        type_text("/sessions claude")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks["claude picker lists the session"] = wait_for_screen(
            master, "show imported context usage", args.timeout, transcript, args.width, args.height
        )
        if not checks["claude picker lists the session"]:
            raise RuntimeError("the session picker did not list the seeded session")
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "imported claude", 2.0, transcript, args.width, args.height
        ):
            os.write(master, b"\r")
        checks["import notice"] = wait_for_screen(
            master, "imported claude", args.timeout, transcript, args.width, args.height
        )
        if not checks["import notice"]:
            raise RuntimeError("the import notice did not appear")
        checks["thread opened with its transcript"] = wait_for_screen(
            master, "first context prompt", args.timeout, transcript, args.width, args.height
        )
        if not checks["thread opened with its transcript"]:
            raise RuntimeError("the imported thread did not open")
        type_text("/context")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks["context command shows the imported context usage"] = wait_for_screen(
            master, "context window: 300.5k used", args.timeout, transcript, args.width, args.height
        )
        if not checks["context command shows the imported context usage"]:
            raise RuntimeError(
                "context command did not show the imported context usage: "
                + screen_text(transcript, args.width, args.height)
            )
        (evidence / "screen-status.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        type_text("/quit")
        time.sleep(0.2)
        for _ in range(2):
            try:
                os.write(master, b"\r")
            except OSError:
                break
            pump(master, 0.4, transcript)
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
            screen_text(transcript, args.width, args.height) + "\n"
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
