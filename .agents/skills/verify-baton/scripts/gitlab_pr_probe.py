#!/usr/bin/env python3
"""Prove a GitLab merge request is created from the real /git picker."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


def git(root: Path, *args: str) -> None:
    result = subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)
    if result.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} failed: {result.stderr}")


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle: str, timeout: float, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-gitlab-pr-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    bare = root / "origin.git"
    log = root / "glab.log"
    for path in (home, repo, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.email", "test@example.test")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "commit.gpgsign", "false")
    (repo / "base.txt").write_text("base\n")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "init")
    git(root, "init", "--bare", "-q", "-b", "main", str(bare))
    git(repo, "remote", "add", "origin", str(bare))
    git(repo, "push", "-q", "-u", "origin", "main")
    git(repo, "checkout", "-q", "-b", "feat/pr")
    (repo / "feature.txt").write_text("feature\n")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "Add feature")
    git(repo, "push", "-q", "-u", "origin", "feat/pr")

    glab = bin_dir / "glab"
    glab.write_text(
        f"""#!/bin/sh
set -eu
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf '%s\\n' '{{"path_with_namespace":"example/repo","default_branch":"main"}}'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '[]\\n'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "create" ]; then
  printf '%s\\n' "$*" > '{log}'
  printf 'https://gitlab.com/example/repo/-/merge_requests/42\\n'
  exit 0
fi
exit 1
"""
    )
    glab.chmod(glab.stat().st_mode | stat.S_IXUSR)
    evidence = Path(args.evidence_dir) / f"gitlab-pr-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_FORGE"] = "gitlab"
    env["BATON_GLAB_BIN"] = str(glab)
    env["CLAUDE_CONFIG_DIR"] = str(home / "claude")
    env["TERM"] = "xterm-256color"
    env["VISUAL"] = "/bin/true"
    env["EDITOR"] = "/bin/true"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            ("composer", wait_for(master, "Ask anything", args.timeout, transcript, args.width, args.height))
        )
        os.write(master, b"/git\r")
        checks.append(
            ("picker", wait_for(master, "Git | whole repository", args.timeout, transcript, args.width, args.height))
        )
        for _ in range(5):
            os.write(master, b"\x1b[B")
            pump(master, 0.15, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "merge request confirmation",
                wait_for(master, "Merge request | example/repo", args.timeout, transcript, args.width, args.height),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "created notice",
                wait_for(master, "opened merge request #42", args.timeout, transcript, args.width, args.height),
            )
        )
        checks.append(
            (
                "created url",
                wait_for(
                    master,
                    "https://gitlab.com/example/repo/-/merge_requests/42",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        time.sleep(0.5)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
    finally:
        try:
            pump(master, 0.2, transcript)
            for character in "/quit":
                os.write(master, character.encode())
                pump(master, 0.03, transcript)
            os.write(master, b"\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
    (evidence / "screen.txt").write_text(rendered)
    logged = log.read_text().strip() if log.exists() else ""
    checks.append(
        (
            "glab arguments",
            all(
                value in logged
                for value in (
                    "mr create",
                    "--source-branch feat/pr",
                    "--target-branch main",
                    "--title Add feature",
                )
            ),
        )
    )
    summary = {
        "checks": {name: ok for name, ok in checks},
        "glab": logged,
        "binary": binary_identity(binary),
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary["checks"]))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if all(ok for _, ok in checks) and exit_code == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
