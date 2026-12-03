#!/usr/bin/env python3
"""Prove orchestrate dispatch visibility and the /workers deep dive."""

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
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

DEFAULT_MODEL = "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"
PLAN = {
    "tasks": [
        {
            "title": "say ok",
            "provider": "codex",
            "model": DEFAULT_MODEL,
            "prompt": "Reply with exactly WORKER_OK. Do not use tools.",
        }
    ]
}


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    home = Path(tempfile.mkdtemp(prefix="baton-orchestrate-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-orchestrate-repo-"))
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    (repo / "README.md").write_text("dispatch probe\n")
    git(repo, "add", "README.md")
    git(repo, "commit", "-qm", "init")
    plan = home / "plan.json"
    plan.write_text(json.dumps(PLAN))

    evidence = Path(args.evidence_dir) / f"orchestrate-worker-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                marks[key] = time.time()
                return True
        return False

    marks: dict[str, float] = {}
    metrics: dict[str, object] = {}
    try:
        assert wait_for("Ask anything", 20, "composer"), "composer missing"
        command = f"/orchestrate --plan-file {plan} dispatch probe"
        for character in command:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        sent = time.time()
        if not wait_for("Orchestrating", 1.0, "orchestrating"):
            os.write(master, b"\r")
            wait_for("Orchestrating", 2.0, "orchestrating")
        coordinator_seen = wait_for("coordinator |", 1.0, "coordinator")
        worker_seen = wait_for("say ok", 10.0, "worker")
        (evidence / "screen-dispatched.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        # Open the worker picker and the worker's own thread.
        workers_sent = time.time()
        for character in "/workers":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        picker = wait_for("workers (", 10.0, "picker")
        thread_row = wait_for("thread ", 10.0, "thread_row")
        (evidence / "screen-workers.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        os.write(master, b"\r")
        opened = wait_for("WORKER_OK", args.timeout, "worker_reply")
        (evidence / "screen-worker-thread.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        metrics = {
            "orchestrating_ms": int((marks["orchestrating"] - sent) * 1000)
            if "orchestrating" in marks
            else None,
            "coordinator_row_ms": int((marks["coordinator"] - sent) * 1000)
            if "coordinator" in marks
            else None,
            "worker_row_ms": int((marks["worker"] - sent) * 1000)
            if "worker" in marks
            else None,
            "picker_ms": int((marks["picker"] - workers_sent) * 1000)
            if "picker" in marks
            else None,
            "thread_row_ms": int((marks["thread_row"] - workers_sent) * 1000)
            if "thread_row" in marks
            else None,
            "coordinator_seen": coordinator_seen,
            "worker_seen": worker_seen,
            "picker": picker,
            "thread_row": thread_row,
            "opened": opened,
        }
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(repo, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "orchestrate-worker-probe-latest.path").write_text(
        str(evidence)
    )
    print(json.dumps(metrics))
    ok = (
        metrics.get("orchestrating_ms") is not None
        and metrics["orchestrating_ms"] <= 1000
        and metrics.get("coordinator_row_ms") is not None
        and metrics["coordinator_row_ms"] <= 1000
        and metrics.get("worker_row_ms") is not None
        and metrics["worker_row_ms"] <= 1000
        and metrics.get("thread_row_ms") is not None
        and metrics.get("opened") is True
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
