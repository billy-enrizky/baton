#!/usr/bin/env python3
"""Prove Tab switches to a worker and back while the composer holds a draft."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from orchestrate_worker_probe import FAKE_CODEX, plan_tasks  # noqa: E402
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
)

DRAFT = "DRAFT_MARKER_42"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--max-tab-ms", type=int, default=250)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-tab-draft-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    release_dir = root / "release"
    evidence = Path(args.evidence_dir) / f"tab-draft-probe-{int(time.time())}"
    for directory in (home, repo, fake_bin, release_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    (repo / "README.md").write_text("tab draft probe\n")
    env_git = os.environ.copy()
    env_git["GIT_AUTHOR_NAME"] = "probe"
    env_git["GIT_AUTHOR_EMAIL"] = "probe@example.com"
    env_git["GIT_COMMITTER_NAME"] = "probe"
    env_git["GIT_COMMITTER_EMAIL"] = "probe@example.com"
    subprocess.run(["git", "init", "-q"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=env_git, check=True)

    tasks = plan_tasks(fake_codex=True, long_worker_title=False)[:2]
    plan = home / "plan.json"
    plan.write_text(json.dumps({"tasks": tasks}))
    titles = [task["title"] for task in tasks]

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["BATON_PROBE_RELEASE_DIR"] = str(release_dir)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            os.environ,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
    marks: dict[str, float] = {}

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def pump(seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.002)

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                marks[key] = time.time()
                return True
            time.sleep(0.002)
        return False

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("the TUI did not show the composer")
        command = f"/orchestrate --plan-file {plan} draft probe"
        for character in command:
            os.write(master, character.encode())
            pump(0.004)
        os.write(master, b"\r")
        if not wait_for("Orchestrating", 5.0, "orchestrating"):
            os.write(master, b"\r")
            if not wait_for("Orchestrating", 5.0, "orchestrating"):
                raise RuntimeError("the orchestration did not start")
        if not wait_for(f"[1] {titles[0]}", 10.0, "worker_row"):
            raise RuntimeError("the first worker row did not appear")
        if not wait_for("2:say ok", 10.0, "first_worker_tab"):
            raise RuntimeError("the first worker tab did not appear")
        if not wait_for("3:say ok again", 10.0, "second_worker_tab"):
            raise RuntimeError("the second worker tab did not appear")
        for character in DRAFT:
            os.write(master, character.encode())
            pump(0.004)
        if not wait_for(DRAFT, 2.0, "draft_typed"):
            raise RuntimeError("the draft did not reach the composer")

        sent = time.time()
        os.write(master, b"\t")
        moved = wait_for(f"opened {titles[0][:40]}", args.max_tab_ms / 1000, "tab")
        tab_ms = int((marks["tab"] - sent) * 1000) if moved else None
        (evidence / "screen-worker.txt").write_text(read_screen() + "\n")

        sent = time.time()
        os.write(master, b"\x1b[Z")
        back = wait_for("coordinator |", args.max_tab_ms / 1000, "backtab")
        back_ms = int((marks["backtab"] - sent) * 1000) if back else None
        returned = wait_for(DRAFT, 2.0, "draft_returned")
        (evidence / "screen-orchestrator.txt").write_text(read_screen() + "\n")

        summary = {
            "binary_sha256": binary_identity(binary),
            "cloud": False,
            "worker_tab_seen": moved,
            "tab_ms": tab_ms,
            "orchestrator_seen": back,
            "backtab_ms": back_ms,
            "draft_returned": returned,
            "max_tab_ms": args.max_tab_ms,
            "screens": ["screen-worker.txt", "screen-orchestrator.txt"],
        }
        passed = (
            moved
            and back
            and returned
            and (tab_ms or 0) <= args.max_tab_ms
            and (back_ms or 0) <= args.max_tab_ms
        )
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            (release_dir / "release").write_text("release")
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "tab-draft-probe-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
