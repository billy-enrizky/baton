#!/usr/bin/env python3
"""Prove `/git` chooses a task folder checkout before running git actions.

The probe creates a two-repository task folder, dirties one checkout, then
drives the real TUI through a PTY: `/git` must list both checkouts with their
branch and dirty state, and Enter must open the normal git picker at the chosen
checkout with its changed file. It spends no tokens.
"""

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
    read_available,
    reap,
    set_size,
)


def run(command: list[str], cwd: Path, env: dict[str, str], timeout: float = 60.0) -> str:
    result = subprocess.run(
        command,
        cwd=cwd,
        env=env,
        check=True,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    return result.stdout


def init_repo(path: Path, name: str, env: dict[str, str]) -> None:
    path.mkdir(parents=True, exist_ok=True)
    hooks = path.parent / "no-hooks"
    hooks.mkdir(exist_ok=True)
    for args in (
        ["init", "-q"],
        ["config", "core.hooksPath", str(hooks)],
        ["config", "commit.gpgsign", "false"],
        ["config", "user.email", "probe@example.com"],
        ["config", "user.name", "probe"],
    ):
        run(["git", *args], path, env)
    (path / "README.md").write_text(f"# {name}\n")
    run(["git", "add", "."], path, env)
    run(["git", "commit", "-q", "-m", "init"], path, env)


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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-task-folder-git-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"task-folder-git-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    env["GIT_CONFIG_NOSYSTEM"] = "1"

    first = root / "repo-first"
    second = root / "repo-second"
    init_repo(first, "first", env)
    init_repo(second, "second", env)
    record = json.loads(
        run(
            [
                str(binary),
                "worktrees",
                "create",
                "Git task",
                "--repo",
                str(first),
                "--repo",
                str(second),
                "--json",
            ],
            work,
            env,
        )
    )
    (evidence / "task-folder.json").write_text(json.dumps(record, indent=2) + "\n")
    target = Path(record["repositories"][1]["path"])
    (target / "dirty.txt").write_text("dirty\n")

    pid = None
    master = None
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(record["path"])
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, args.width, args.height)
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/git\r")
        if not wait_for_screen(
            master, "Git | task folder", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the task folder git picker did not open")
        if not wait_for_screen(
            master, "repo-second", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the picker does not name the second checkout")
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen-picker.txt").write_text(text + "\n")
        if "repo-first" not in text:
            raise RuntimeError("the picker does not name the first checkout")
        if "dirty" not in text:
            raise RuntimeError("the picker does not show the dirty checkout")

        os.write(master, b"\x1b[B")
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "Git | whole repository", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the repository git picker did not open")
        if not wait_for_screen(
            master, "dirty.txt", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the repository git picker does not show the changed file")
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen-repository.txt").write_text("\n".join(screen.lines()) + "\n")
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
