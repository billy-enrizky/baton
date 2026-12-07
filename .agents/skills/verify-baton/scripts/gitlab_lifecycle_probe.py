#!/usr/bin/env python3
"""Prove GitLab checks, review, and merge through the real TUI."""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def type_text(master, text, transcript):
    for character in text:
        os.write(master, character.encode())
        pump(master, 0.01, transcript)


def git(cwd: Path, args: list[str]) -> str:
    return subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-gitlab-lifecycle-"))
    home = root / "home"
    workdir = root / "repo"
    home.mkdir()
    workdir.mkdir()
    git(workdir, ["init", "-q", "-b", "main"])
    git(workdir, ["config", "user.name", "Probe"])
    git(workdir, ["config", "user.email", "probe@example.test"])
    (workdir / "README.md").write_text("gitlab lifecycle probe\n")
    git(workdir, ["add", "."])
    git(workdir, ["commit", "-q", "-m", "Probe commit"])
    git(workdir, ["checkout", "-q", "-b", "feat/pr"])
    git(workdir, ["remote", "add", "origin", "https://gitlab.com/example/repo.git"])
    head = git(workdir, ["rev-parse", "HEAD"])
    log = workdir / "glab.log"
    glab = root / "glab"
    glab.write_text(
        f'''#!/bin/sh
set -eu
if [ "$1" = "mr" ] && [ "$2" = "view" ]; then
  printf '%s\\n' '{{"iid":42,"title":"Add lifecycle","web_url":"https://gitlab.com/example/repo/-/merge_requests/42","state":"opened","detailed_merge_status":"mergeable","has_conflicts":false,"source_branch":"feat/pr","sha":"{head}","draft":false}}'
  exit 0
fi
if [ "$1" = "ci" ] && [ "$2" = "status" ]; then
  printf '%s\\n' '{{"pipeline":{{"id":7,"status":"success","web_url":"https://gitlab.com/example/repo/-/pipelines/7"}},"jobs":[{{"id":1,"name":"test","stage":"test","status":"success","allow_failure":false,"web_url":""}},{{"id":2,"name":"lint","stage":"check","status":"failed","allow_failure":false,"web_url":""}}]}}'
  exit 0
fi
if [ "$1" = "mr" ] && {{ [ "$2" = "approve" ] || [ "$2" = "note" ] || [ "$2" = "merge" ]; }}; then
  printf '%s\\n' "$*" >> '{log}'
  exit 0
fi
exit 1
'''
    )
    glab.chmod(glab.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"gitlab-lifecycle-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_GLAB_BIN"] = str(glab)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    rendered = ""
    try:
        assert wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ), "composer"

        type_text(master, "/git checks", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "checks header",
                wait_for_screen(
                    master,
                    "Merge request checks | #42",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "pipeline row",
                wait_for_screen(
                    master,
                    "✓ pipeline | success",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "job rows",
                wait_for_screen(
                    master,
                    "✓ test | success",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)

        type_text(master, "/git review approve", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "review confirmation",
                wait_for_screen(
                    master,
                    "Merge request #42 | Approve",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "approved notice",
                wait_for_screen(
                    master,
                    "approved merge request #42",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )

        type_text(master, "/git merge squash", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "merge confirmation",
                wait_for_screen(
                    master,
                    "Merge request #42 | Squash",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "merged notice",
                wait_for_screen(
                    master,
                    "merged merge request #42",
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
        logged = log.read_text() if log.exists() else ""
        checks.append(("approved arguments", "mr approve 42 --sha" in logged))
        checks.append(
            (
                "merge arguments",
                "mr merge 42" in logged and "--squash" in logged and "--yes" in logged,
            )
        )
    finally:
        try:
            pump(master, 0.2, transcript)
            type_text(master, "/quit", transcript)
            os.write(master, b"\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)

    (evidence / "screen.txt").write_text(rendered)
    logged = log.read_text() if log.exists() else ""
    summary = {
        "checks": {name: ok for name, ok in checks},
        "glab": logged,
        "binary": binary_identity(binary),
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    latest = Path(args.evidence_dir) / "gitlab-lifecycle-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if all(ok for _, ok in checks) and exit_code == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
