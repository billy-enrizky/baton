#!/usr/bin/env python3
"""Prove the coordinator shows planning phases in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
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
    read_available,
    reap,
    set_size,
)

GOAL = "What is 2 + 2? Reply with the number only."


def screen_text(width: int, height: int, transcript: bytearray) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(fd, predicate, timeout, width, height, transcript):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if predicate(screen_text(width, height, transcript)):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-orchestrate-progress-"))
    home = root / "home"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"orchestrate-progress-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    repo.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    (home / "roles.json").write_text(
        json.dumps(
            {
                "review": False,
                "roles": {
                    name: {
                        "provider": "codex",
                        "model": "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                    }
                    for name in ("orchestrator", "planner", "implementor", "reviewer")
                },
            }
        )
        + "\n"
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
    (repo / "README.md").write_text("progress probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    exit_code = None
    reaped = False
    error = None
    try:
        if not wait_for_screen(
            master,
            lambda screen: "Ask anything" in screen,
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        command = f"/orchestrate {GOAL}"
        for character in command:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        coordinator = wait_for_screen(
            master,
            lambda screen: "coordinator |" in screen,
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        checks.append(("coordinator row", coordinator))
        banner = wait_for_screen(
            master,
            lambda screen: "   orchestrating |" in screen,
            5.0,
            args.width,
            args.height,
            transcript,
        )
        checks.append(("banner orchestrating", banner))
        phase = wait_for_screen(
            master,
            lambda screen: "planner attempt 1" in screen,
            60.0,
            args.width,
            args.height,
            transcript,
        )
        checks.append(("planner attempt row", phase))
        (evidence / "planner-screen.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )
        settled = wait_for_screen(
            master,
            lambda screen: (
                "plan ready:" in screen
                or "planner failed" in screen
                or (
                    "orchestration" in screen
                    and "completed" in screen
                    and "summary:" in screen
                )
            ),
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        checks.append(("plan outcome row", settled))
        (evidence / "outcome-screen.txt").write_text(
            screen_text(args.width, args.height, transcript) + "\n"
        )
        os.write(master, b"\x03")
        pump(master, 0.3, transcript)
        os.write(master, b"\x03")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        reaped = True
        passed = exit_code == 0 and all(ok for _, ok in checks)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        passed = False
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
    summary = {
        "checks": {name: ok for name, ok in checks},
        "passed": passed,
        "error": error,
        "exit_code": exit_code,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    (Path(args.evidence_dir) / "orchestrate-progress-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
