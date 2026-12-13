#!/usr/bin/env python3
"""Prove the worktree picker scopes to the current project and toggles all.

Two projects each own one task folder. The probe starts the real TUI inside
the first project, opens `/worktrees`, checks that only the first folder is
listed, presses `p` to show both projects, and presses `p` again to return.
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


def init_repo(root: Path, name: str, env: dict[str, str]) -> Path:
    repo = root / name
    hooks = root / "no-hooks"
    hooks.mkdir(exist_ok=True)
    repo.mkdir(parents=True, exist_ok=True)
    for args in (
        ["init", "-q", "-b", "main"],
        ["config", "core.hooksPath", str(hooks)],
        ["config", "commit.gpgsign", "false"],
        ["config", "user.email", "probe@example.com"],
        ["config", "user.name", "probe"],
    ):
        run(["git", *args], repo, env)
    (repo / "README.md").write_text(f"# {name}\n")
    run(["git", "add", "."], repo, env)
    run(["git", "commit", "-q", "-m", "init"], repo, env)
    return repo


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
    parser.add_argument("--width", type=int, default=130)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-worktrees-scope-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"worktrees-scope-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    env["GIT_CONFIG_NOSYSTEM"] = "1"

    first = init_repo(root, "project-first", env)
    second = init_repo(root, "project-second", env)
    for repo, title in ((first, "First task"), (second, "Second task")):
        run(
            [
                str(binary),
                "worktrees",
                "create",
                title,
                "--repo",
                str(repo),
                "--json",
            ],
            work,
            env,
        )

    pid = None
    master = None
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(first)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, args.width, args.height)
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/worktrees\r")
        if not wait_for_screen(
            master, "first-task", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the picker did not load the current project")
        text = screen_text(args.width, args.height, transcript)
        if "p all" not in text:
            raise RuntimeError("the picker did not scope to the current project")
        (evidence / "screen-project.txt").write_text(text + "\n")
        if "first-task" not in text:
            raise RuntimeError("the current project's task folder is missing")
        if "second-task" in text:
            raise RuntimeError("another project's task folder is listed")

        os.write(master, b"p")
        if not wait_for_screen(
            master, "second-task", args.timeout, args.width, args.height, transcript
        ):
            (evidence / "screen-all-failure.txt").write_text(
                screen_text(args.width, args.height, transcript) + "\n"
            )
            raise RuntimeError("the second project's task folder is missing in all mode")
        text = screen_text(args.width, args.height, transcript)
        if "all projects | p project" not in text:
            raise RuntimeError("the picker did not switch to all projects")
        (evidence / "screen-all.txt").write_text(text + "\n")

        os.write(master, b"p")
        if not wait_for_screen(
            master, "worktrees | 1 |", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the picker did not return to the project scope")
        pump(master, 0.3, transcript)
        text = screen_text(args.width, args.height, transcript)
        if "p all" not in text:
            raise RuntimeError("the picker did not return to the project scope")
        (evidence / "screen-project-again.txt").write_text(text + "\n")
        if "second-task" in text:
            raise RuntimeError("the second project's task folder stayed visible")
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
