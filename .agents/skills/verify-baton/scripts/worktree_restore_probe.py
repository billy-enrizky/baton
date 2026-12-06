#!/usr/bin/env python3
"""Prove task-folder restore through the real CLI and the real TUI picker."""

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


def run(command: list[str], cwd: Path, env: dict[str, str], timeout: float = 30.0) -> str:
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


def init_repo(path: Path, env: dict[str, str]) -> None:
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
    (path / "a.txt").write_text("base\n")
    run(["git", "add", "."], path, env)
    run(["git", "commit", "-q", "-m", "init"], path, env)


def create_task_folder(binary: Path, home: Path, work: Path, env: dict[str, str], repos: list[Path]) -> dict:
    argv = [
        str(binary),
        "--cwd",
        str(work),
        "worktrees",
        "create",
        "Restore task",
    ]
    for repo in repos:
        argv.extend(["--repo", str(repo)])
    argv.extend(["--json"])
    return json.loads(run(argv, work, env))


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
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-worktree-restore-"))
    home = root / "home"
    home_cli = root / "home-cli"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"worktree-restore-{int(time.time())}"
    for path in (home, home_cli, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env_cli = dict(env)
    env_cli["BATON_HOME"] = str(home_cli)

    first = root / "repo-first"
    second = root / "repo-second"
    init_repo(first, env)
    init_repo(second, env)

    # CLI path: create, remove one checkout, restore twice through --json.
    cli_record = create_task_folder(binary, home_cli, work, env_cli, [first, second])
    cli_missing = cli_record["repositories"][1]
    run(
        ["git", "worktree", "remove", "--force", cli_missing["path"]],
        Path(cli_missing["source"]),
        env_cli,
    )
    cli_output = json.loads(
        run(
            [str(binary), "--cwd", str(work), "worktrees", "--restore", cli_record["path"], "--json"],
            work,
            env_cli,
        )
    )
    cli_again = json.loads(
        run(
            [str(binary), "--cwd", str(work), "worktrees", "--restore", cli_record["path"], "--json"],
            work,
            env_cli,
        )
    )
    (evidence / "cli-restore.json").write_text(json.dumps(cli_output, indent=2) + "\n")
    (evidence / "cli-restore-again.json").write_text(json.dumps(cli_again, indent=2) + "\n")

    # TUI path: a second folded task folder, then the picker's r action.
    tui_record = create_task_folder(binary, home, work, env, [first, second])
    tui_missing = tui_record["repositories"][1]
    run(["git", "worktree", "remove", "--force", tui_missing["path"]], Path(tui_missing["source"]), env)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/worktrees\r")
        if not wait_for_screen(
            master, "r restore", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the worktree picker did not name the restore key")
        os.write(master, b"r")
        if not wait_for_screen(
            master, "restored 1 checkout(s)", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the picker restore did not report one restored checkout")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen-restored.txt").write_text(text + "\n")
        if "r restore" not in text:
            raise RuntimeError("the picker hint is missing from the final screen")
        restored_path = Path(tui_missing["path"])
        if not (restored_path / "a.txt").is_file():
            raise RuntimeError("the TUI did not recreate the missing checkout")
        if not cli_output.get("restored"):
            raise RuntimeError("the CLI restore did not report a recreated checkout")
        if cli_again.get("restored"):
            raise RuntimeError("the second CLI restore was not a no-op")
        if not (Path(cli_missing["path"]) / "a.txt").is_file():
            raise RuntimeError("the CLI did not recreate the missing checkout")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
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
