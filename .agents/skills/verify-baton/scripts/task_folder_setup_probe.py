#!/usr/bin/env python3
"""Prove each repository setup runs in its own task folder checkout.

Two repositories carry a trusted `baton.json` setup that writes a marker with
the repository name. The probe drives the real CLI and the real TUI through a
PTY, then reads the task folder marker and checks both checkout files. It
spends no tokens and never touches the live store.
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
    (path / "baton.json").write_text(
        json.dumps({"worktree": {"setup": [f"printf {name} > from-task-folder.txt"]}}) + "\n"
    )
    run(["git", "add", "."], path, env)
    run(["git", "commit", "-q", "-m", "init"], path, env)


def trust(binary: Path, home: Path, work: Path, repo: Path, env: dict[str, str]) -> None:
    local = dict(env)
    local["BATON_HOME"] = str(home)
    run([str(binary), "project", "trust", str(repo), "--json"], work, local)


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


def read_marker(home: Path) -> dict:
    markers = list(home.glob("worktrees/*/probe-task/.baton-task-folder.json"))
    if len(markers) != 1:
        raise RuntimeError(f"expected one task folder marker, found {markers}")
    return json.loads(markers[0].read_text())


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

    root = Path(tempfile.mkdtemp(prefix="baton-task-folder-setup-"))
    home_cli = root / "home-cli"
    home_tui = root / "home-tui"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"task-folder-setup-{int(time.time())}"
    for path in (home_cli, home_tui, work, evidence):
        path.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["BATON_HOME"] = str(home_tui)

    first = root / "repo-first"
    second = root / "repo-second"
    init_repo(first, "first", env)
    init_repo(second, "second", env)
    trust(binary, home_cli, work, first, env)
    trust(binary, home_cli, work, second, env)
    trust(binary, home_tui, work, first, env)
    trust(binary, home_tui, work, second, env)

    pid = None
    master = None
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        cli_env = dict(env)
        cli_env["BATON_HOME"] = str(home_cli)
        cli_record = json.loads(
            run(
                [
                    str(binary),
                    "--cwd",
                    str(work),
                    "worktrees",
                    "create",
                    "Probe task",
                    "--repo",
                    str(first),
                    "--repo",
                    str(second),
                    "--json",
                ],
                work,
                cli_env,
            )
        )
        (evidence / "cli-create.json").write_text(json.dumps(cli_record, indent=2) + "\n")
        statuses = [row["status"] for row in cli_record["setup"]]
        if statuses != ["completed", "completed"]:
            raise RuntimeError(f"CLI setup statuses: {statuses}")
        for repository, expected in zip(cli_record["repositories"], ["first", "second"]):
            value = (Path(repository["path"]) / "from-task-folder.txt").read_text()
            if value.strip() != expected:
                raise RuntimeError(f"CLI checkout {repository['path']} holds {value!r}")

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(work)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, args.width, args.height)
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(
            master,
            f"/worktree Probe task --repo {first} --repo {second}\r".encode(),
        )
        if not wait_for_screen(
            master,
            "running trusted setup for 2 repositories",
            args.timeout,
            args.width,
            args.height,
            transcript,
        ):
            raise RuntimeError("the TUI did not announce two repository setups")
        if not wait_for_screen(
            master, "setup completed", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the task folder setup did not complete")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen-setup.txt").write_text(text + "\n")
        marker = read_marker(home_tui)
        for repository, expected in zip(marker["repositories"], ["first", "second"]):
            value = (Path(repository["path"]) / "from-task-folder.txt").read_text()
            if value.strip() != expected:
                raise RuntimeError(f"TUI checkout {repository['path']} holds {value!r}")
        if "[repo-first]" not in text or "[repo-second]" not in text:
            raise RuntimeError("the setup overlay does not name both checkouts")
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
