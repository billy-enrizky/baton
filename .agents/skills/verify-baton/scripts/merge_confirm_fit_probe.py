#!/usr/bin/env python3
"""Prove a merge confirmation refuses Enter until its full warning fits."""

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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size, wait_for  # noqa: E402


def git(repo: Path, *args: str) -> None:
    subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-merge-confirm-"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir()
    repo.mkdir()
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "Probe")
    (repo / "file.txt").write_text("probe\n")
    git(repo, "add", "file.txt")
    git(repo, "commit", "-q", "-m", "probe")
    head = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=repo, check=True, capture_output=True, text=True
    ).stdout.strip()
    gh = root / "fake-gh"
    merge_args = root / "merge-args.txt"
    gh.write_text(
        f"""#!/bin/sh
set -eu
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\\n' '{{"number":42,"title":"Add merge","url":"https://github.com/example/repo/pull/42","state":"OPEN","headRefName":"main","headRefOid":"{head}","isDraft":false,"mergeable":"MERGEABLE"}}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "merge" ]; then
  printf '%s\\n' "$@" > "$BATON_MERGE_ARGS"
  exit 0
fi
exit 1
"""
    )
    gh.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_GH_BIN=str(gh),
        BATON_MERGE_ARGS=str(merge_args),
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, 120, 40)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 2.0, transcript)
        os.write(master, b"/git merge\r")
        pump(master, 1.0, transcript)
        os.write(master, b"\r")
        pump(master, 1.0, transcript)
        checks["confirmation"] = "Pull request #42" in transcript.decode(
            "utf-8", "replace"
        )

        set_size(master, 50, 20)
        os.write(master, b"\x1b[B")
        pump(master, 0.8, transcript)
        small = screen_text(transcript[-12000:], 50, 20)
        checks["resize warning"] = "Resize to review" in small

        os.write(master, b"\r")
        pump(master, 1.0, transcript)
        checks["enter refused"] = not merge_args.exists()

        set_size(master, 120, 40)
        os.write(master, b"\x1b[B")
        pump(master, 0.8, transcript)
        wide = transcript.decode("utf-8", "replace")
        checks["full warning"] = "the merge runs on the forge" in wide

        os.write(master, b"\r")
        for _ in range(40):
            pump(master, 0.2, transcript)
            if merge_args.exists():
                break
        checks["merge after resize"] = merge_args.exists()
    finally:
        try:
            os.write(master, b"\x1b")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"merge-confirm-fit-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(screen_text(transcript, 120, 40) + "\n")
        summary = {
            "checks": checks,
            "passed": all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
