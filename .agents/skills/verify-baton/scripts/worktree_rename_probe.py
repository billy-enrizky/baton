#!/usr/bin/env python3
"""Prove task-folder branch rename through the real CLI and TUI prompt."""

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


def run(command: list[str], cwd: Path, env: dict[str, str], check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(
        command,
        cwd=cwd,
        env=env,
        check=check,
        capture_output=True,
        text=True,
        timeout=30,
    )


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
    argv = [str(binary), "--cwd", str(work), "worktrees", "create", "Rename task"]
    for repo in repos:
        argv.extend(["--repo", str(repo)])
    argv.extend(["--json"])
    return json.loads(run(argv, work, env).stdout)


def checkout_branch(path: str, env: dict[str, str]) -> str:
    return run(["git", "rev-parse", "--abbrev-ref", "HEAD"], Path(path), env).stdout.strip()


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

    root = Path(tempfile.mkdtemp(prefix="baton-worktree-rename-"))
    home = root / "home"
    home_cli = root / "home-cli"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"worktree-rename-{int(time.time())}"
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

    # CLI path.
    cli_record = create_task_folder(binary, home_cli, work, env_cli, [first, second])
    cli_output = json.loads(
        run(
            [
                str(binary),
                "--cwd",
                str(work),
                "worktrees",
                "rename-branch",
                cli_record["path"],
                "feat/cli",
                "--json",
            ],
            work,
            env_cli,
        ).stdout
    )
    (evidence / "cli-rename.json").write_text(json.dumps(cli_output, indent=2) + "\n")
    if cli_output.get("branch") != "feat/cli":
        raise RuntimeError("the CLI did not record the new branch")
    for repository in cli_record["repositories"]:
        if checkout_branch(repository["path"], env_cli) != "feat/cli":
            raise RuntimeError("the CLI left a checkout on the old branch")
    refused = run(
        [
            str(binary),
            "--cwd",
            str(work),
            "worktrees",
            "rename-branch",
            cli_record["path"],
            "feat/cli",
        ],
        work,
        env_cli,
        check=False,
    )
    if refused.returncode == 0 or "already on" not in refused.stderr:
        raise RuntimeError("a second identical rename was not refused")

    # TUI path.
    tui_record = create_task_folder(binary, home, work, env, [first, second])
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
            master, "n rename", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the worktree picker did not name the rename key")
        os.write(master, b"n")
        if not wait_for_screen(
            master, "rename task branch", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the rename prompt did not open")
        os.write(master, b"\x15")
        os.write(master, b"feat/tui")
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "renamed Rename task to feat/tui", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the TUI did not report the renamed branch")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen-renamed.txt").write_text("\n".join(screen.lines()) + "\n")
        for repository in tui_record["repositories"]:
            if checkout_branch(repository["path"], env) != "feat/tui":
                raise RuntimeError("the TUI left a checkout on the old branch")
        marker = json.loads(
            (Path(tui_record["path"]) / ".baton-task-folder.json").read_text()
        )
        if marker.get("branch") != "feat/tui":
            raise RuntimeError("the marker did not record the new branch")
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
