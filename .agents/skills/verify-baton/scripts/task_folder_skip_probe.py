#!/usr/bin/env python3
"""Prove a task folder leaves out a repository Git cannot read and names it.

The CLI leg creates a task folder from one readable repository, a missing path,
and a bare-repository container that `rev-parse --show-toplevel` refuses, then
checks the JSON and the durable marker name both skipped repositories, and that
a plan with only the missing repository fails without creating a folder. The
TUI leg drives the real `/worktree` command through a PTY and checks the notice
and the marker name the skipped repository. It spends no model tokens.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def git(repo: Path, *args: str, env=None) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", *args], cwd=repo, env=env, capture_output=True, text=True, check=False
    )


def init_repo(repo: Path, env) -> None:
    repo.mkdir(parents=True)
    for command in (
        ("init", "-q", "-b", "main"),
        ("config", "user.email", "probe@example.com"),
        ("config", "user.name", "probe"),
        ("config", "commit.gpgsign", "false"),
    ):
        result = git(repo, *command, env=env)
        if result.returncode != 0:
            raise RuntimeError(f"git {command}: {result.stderr.strip()}")
    (repo / "a.txt").write_text("base\n")
    git(repo, "add", "a.txt", env=env)
    result = git(repo, "commit", "-qm", "init", env=env)
    if result.returncode != 0:
        raise RuntimeError(f"git commit: {result.stderr.strip()}")


def bare_container(source: Path, container: Path, env) -> None:
    container.mkdir(parents=True)
    result = git(
        container,
        "clone",
        "-q",
        "--bare",
        str(source),
        str(container / ".bare"),
        env=env,
    )
    if result.returncode != 0:
        raise RuntimeError(f"git clone --bare: {result.stderr.strip()}")
    (container / ".git").write_text("gitdir: ./.bare\n")
    branch = git(source, "branch", "--show-current", env=env).stdout.strip()
    result = git(container, "worktree", "add", "-q", "main", branch, env=env)
    if result.returncode != 0:
        raise RuntimeError(f"git worktree add: {result.stderr.strip()}")


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.02)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-task-skip-"))
    home = root / "home"
    home.mkdir()
    gitconfig = root / "gitconfig"
    gitconfig.write_text("")
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(gitconfig)

    evidence = (
        Path(args.evidence_dir) / f"task-folder-skip-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    error = None
    record: dict = {}
    try:
        good = root / "good"
        init_repo(good, env)
        missing = root / "missing-repo"
        container = root / "tools"
        bare_container(good, container, env)

        created = subprocess.run(
            [
                str(binary),
                "worktrees",
                "create",
                "Skip task",
                "--repo",
                str(good),
                "--repo",
                str(missing),
                "--repo",
                str(container),
                "--json",
            ],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        checks["cli create exits zero"] = created.returncode == 0
        value = json.loads(created.stdout) if created.returncode == 0 else {}
        repositories = value.get("repositories", [])
        skipped = value.get("skipped", [])
        checks["cli created one checkout"] = len(repositories) == 1
        checks["cli named two skipped"] = len(skipped) == 2
        sources = [entry.get("source") for entry in skipped]
        checks["cli names the missing path"] = sources[:1] == [str(missing)]
        checks["cli names the bare container"] = sources[1:2] == [str(container)]
        reasons = " ".join(entry.get("reason", "") for entry in skipped)
        checks["cli reason names the missing path"] = "No such file or directory" in reasons
        checks["cli reason names the bare container"] = "work tree" in reasons
        folder = Path(value.get("path", root / "no-folder"))
        marker_path = folder / ".baton-task-folder.json"
        marker = (
            json.loads(marker_path.read_text()) if marker_path.is_file() else {}
        )
        checks["marker keeps the skipped names"] = [
            entry.get("source") for entry in marker.get("skipped", [])
        ] == sources
        checks["checkout exists"] = bool(repositories) and Path(
            repositories[0]["path"]
        ).is_dir()
        record = {"created": value}

        listed = subprocess.run(
            [str(binary), "worktrees", "--json"],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        listed_value = json.loads(listed.stdout) if listed.returncode == 0 else {}
        checks["worktrees lists the folder"] = any(
            entry.get("path") == str(folder)
            for entry in listed_value.get("worktrees", [])
        )
        cleaned = subprocess.run(
            [str(binary), "worktrees", "--clean", "--force", "--json"],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        checks["clean removes the folder"] = cleaned.returncode == 0 and not folder.exists()

        refused = subprocess.run(
            [
                str(binary),
                "worktrees",
                "create",
                "No readable",
                "--repo",
                str(missing),
                "--json",
            ],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        checks["cli refuses with no readable repository"] = refused.returncode != 0
        checks["refusal names the readable requirement"] = (
            "at least one readable repository" in refused.stderr
        )
        checks["refusal names the skipped path"] = str(missing) in refused.stderr
        leftovers = list((home / "worktrees").rglob(".baton-task-folder.json"))
        checks["refusal creates no folder"] = not leftovers

        tui_home = root / "tui-home"
        tui_home.mkdir()
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(root)
            child_env = os.environ.copy()
            child_env["BATON_HOME"] = str(tui_home)
            child_env["TERM"] = "xterm-256color"
            child_env["GIT_CONFIG_NOSYSTEM"] = "1"
            child_env["GIT_CONFIG_GLOBAL"] = str(gitconfig)
            os.execvpe(str(binary), [str(binary)], child_env)
        probe.set_size(master, args.width, args.height)
        transcript = bytearray()
        try:
            checks["composer"] = wait_for(
                master, "Ask anything", args.timeout, transcript, args.width, args.height
            )
            command = f"/worktree Skip Tui --repo {good} --repo {missing}\r"
            os.write(master, command.encode())
            checks["tui notice names the left out repository"] = wait_for(
                master,
                "left out 1 repository",
                args.timeout,
                transcript,
                args.width,
                args.height,
            )
            screen = screen_text(transcript, args.width, args.height)
            checks["tui notice names the missing path"] = str(missing) in screen
            markers = list((tui_home / "worktrees").rglob(".baton-task-folder.json"))
            checks["tui created one task folder"] = len(markers) == 1
            tui_marker = json.loads(markers[0].read_text()) if markers else {}
            checks["tui marker names the skipped path"] = [
                entry.get("source") for entry in tui_marker.get("skipped", [])
            ] == [str(missing)]
            checks["tui marker has one checkout"] = (
                len(tui_marker.get("repositories", [])) == 1
            )
            (evidence / "screen.txt").write_text(screen + "\n")
        finally:
            try:
                os.write(master, b"/quit\r")
                probe.pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                probe.reap(pid, 5)
            except Exception:
                pass
    except Exception as failure:  # noqa: BLE001
        error = str(failure)
    finally:
        passed = error is None and len(checks) == 21 and all(checks.values())
        summary = {
            "checks": checks,
            "error": error,
            "record": record,
            "binary": probe.binary_identity(binary),
            "passed": passed,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
