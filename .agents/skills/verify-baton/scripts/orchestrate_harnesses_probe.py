#!/usr/bin/env python3
"""Measure orchestration dispatch and deep-dive visibility for every adapter family."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from harness_reply_sync_probe import (  # noqa: E402
    FAKE_ACP,
    FAKE_CLAUDE,
    FAKE_CODEX,
    FAKE_OPENCODE,
    write_fake,
)
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

PROMPT = "Reply with a short confirmation. Do not use tools."
MARKER = "SYNC_OK"
CASES = (
    ("codex", "codex", "gpt-test", FAKE_CODEX),
    ("claude", "claude", "claude-test", FAKE_CLAUDE),
    ("acp", "grok", "grok-test", FAKE_ACP),
    ("opencode", "opencode", "test/model", FAKE_OPENCODE),
)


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
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--max-dispatch-ms", type=int, default=1000)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(json.dumps({"passed": False, "error": f"missing binary: {binary}"}))
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-orchestrate-harnesses-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    gate_dir = root / "gate"
    for path in (home, repo, bin_dir, gate_dir):
        path.mkdir()
    for _case, command, _model, source in CASES:
        write_fake(bin_dir, command, source)
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    (repo / "README.md").write_text("all-harness orchestrate probe\n")
    git(repo, "add", "README.md")
    git(repo, "commit", "-qm", "init")
    plan = root / "plan.json"
    plan.write_text(
        json.dumps(
            {
                "tasks": [
                    {
                        "title": f"{case} worker",
                        "provider": provider,
                        "model": model,
                        "prompt": PROMPT,
                    }
                    for case, provider, model, _source in CASES
                ]
            }
        )
    )
    evidence = Path(args.evidence_dir) / f"orchestrate-harnesses-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(root / "claude-config")
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        env["BATON_SYNC_GATE_DIR"] = str(gate_dir)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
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

    def wait_until(predicate, limit: float, key: str) -> bool:
        deadline = time.time() + limit
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if predicate(read_screen()):
                marks[key] = time.time()
                return True
        return False

    def wait_for(needle: str, limit: float, key: str) -> bool:
        return wait_until(lambda text: needle in text, limit, key)

    def all_worker_rows(text: str) -> bool:
        return all(f"[{index}] {case} worker" in text for index, (case, *_rest) in enumerate(CASES, 1))

    def all_thread_rows(text: str) -> bool:
        for index, (case, provider, model, _source) in enumerate(CASES, 1):
            pattern = (
                rf"{index} \[[^\]]+\] {re.escape(case)} worker \| "
                rf"{re.escape(provider)}/{re.escape(model)} \| thread [0-9a-f]{{8}}"
            )
            if not re.search(pattern, text):
                return False
        return True

    def marker_in_worker_transcript(text: str) -> bool:
        lines = text.splitlines()
        marker = next((index for index, line in enumerate(lines) if MARKER in line), None)
        orchestration = next(
            (
                index
                for index, line in enumerate(lines)
                if "Orchestrating" in line or "coordinator |" in line
            ),
            len(lines),
        )
        return marker is not None and marker < orchestration

    metrics: dict[str, object] = {}
    try:
        assert wait_for("Ask anything", 20, "composer"), "composer missing"
        command = f"/orchestrate --plan-file {plan} all harnesses"
        for character in command:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        sent = time.time()
        orchestrating = wait_for("Orchestrating", 2.0, "orchestrating")
        coordinator = wait_for("coordinator |", args.max_dispatch_ms / 1000, "coordinator")
        workers = wait_until(all_worker_rows, args.max_dispatch_ms / 1000, "workers")
        (evidence / "screen-dispatched.txt").write_text(read_screen())

        for character in "/workers":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        workers_sent = time.time()
        picker = wait_for("workers (", args.max_dispatch_ms / 1000, "picker")
        threads = wait_until(all_thread_rows, args.max_dispatch_ms / 1000, "threads")
        picker_screen = read_screen()
        (evidence / "screen-workers.txt").write_text(picker_screen)

        # Open the Claude worker, a non-Codex adapter family.
        os.write(master, b"\x1b[B")
        pump(master, 0.01, transcript)
        os.write(master, b"\r")
        deep_dive_sent = time.time()
        opened = wait_for("opened claude worker", args.max_dispatch_ms / 1000, "opened")
        (gate_dir / "tool_release").write_text("release")
        (gate_dir / "text_release").write_text("release")
        reply = wait_until(marker_in_worker_transcript, args.timeout, "reply")
        metrics = {
            "orchestrating_ms": int((marks["orchestrating"] - sent) * 1000)
            if "orchestrating" in marks
            else None,
            "coordinator_row_ms": int((marks["coordinator"] - sent) * 1000)
            if "coordinator" in marks
            else None,
            "all_worker_rows_ms": int((marks["workers"] - sent) * 1000)
            if "workers" in marks
            else None,
            "picker_ms": int((marks["picker"] - workers_sent) * 1000)
            if "picker" in marks
            else None,
            "all_thread_rows_ms": int((marks["threads"] - workers_sent) * 1000)
            if "threads" in marks
            else None,
            "opened_ms": int((marks["opened"] - deep_dive_sent) * 1000)
            if "opened" in marks
            else None,
            "orchestrating_seen": orchestrating,
            "coordinator_seen": coordinator,
            "all_worker_rows_seen": workers,
            "picker_seen": picker,
            "all_thread_rows_seen": threads,
            "opened": opened,
            "reply_seen": reply,
            "max_dispatch_ms": args.max_dispatch_ms,
        }
        if not picker or not threads:
            metrics["screen_workers"] = picker_screen
        (evidence / "screen-worker.txt").write_text(read_screen())
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        for name in ("tool_release", "text_release"):
            try:
                (gate_dir / name).write_text("release")
            except OSError:
                pass
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        for _case, command, _model, _source in CASES:
            for name in ("calls", "errors"):
                source = bin_dir / f"{command}.{name}"
                if source.exists():
                    shutil.copyfile(source, evidence / f"{command}.{name}")
        shutil.rmtree(root, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "orchestrate-harnesses-latest.path").write_text(str(evidence))
    print(json.dumps(metrics))
    budget = args.max_dispatch_ms
    ok = (
        metrics.get("orchestrating_ms") is not None
        and metrics["orchestrating_ms"] <= budget
        and metrics.get("coordinator_row_ms") is not None
        and metrics["coordinator_row_ms"] <= budget
        and metrics.get("all_worker_rows_ms") is not None
        and metrics["all_worker_rows_ms"] <= budget
        and metrics.get("picker_ms") is not None
        and metrics["picker_ms"] <= budget
        and metrics.get("all_thread_rows_ms") is not None
        and metrics["all_thread_rows_ms"] <= budget
        and metrics.get("opened_ms") is not None
        and metrics["opened_ms"] <= budget
        and metrics.get("all_worker_rows_seen") is True
        and metrics.get("all_thread_rows_seen") is True
        and metrics.get("opened") is True
        and metrics.get("reply_seen") is True
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
