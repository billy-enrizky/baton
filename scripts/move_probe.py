#!/usr/bin/env python3
"""Prove /move updates a stored thread, clears sessions, and keeps the git index."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "tui_probe", HERE.parent / ".agents/skills/verify-baton/scripts/tui_probe.py"
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-move-"))
    home = root / "home"
    old = root / "old"
    new = root / "new"
    for directory in (home, old, new, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    created = subprocess.run(
        [binary, "new", "move-proof", "-C", str(old)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    db = home / "baton.sqlite"
    con = sqlite3.connect(db)
    thread = con.execute("select id from threads limit 1").fetchone()[0]
    con.execute(
        "insert into provider_sessions(thread_id,provider,native_session_id,updated_at,covered_turn) values(?,?,?,?,0)",
        (thread, "codex", "codex-old", "2026-12-07T00:00:00Z"),
    )
    con.execute(
        "insert into provider_sessions(thread_id,provider,native_session_id,updated_at,covered_turn) values(?,?,?,?,0)",
        (thread, "claude", "claude-old", "2026-12-07T00:00:00Z"),
    )
    con.commit()
    con.close()
    git = subprocess.run(["git", "init", "-q"], cwd=old, capture_output=True, text=True)
    if git.returncode != 0:
        raise RuntimeError(f"git init failed: {git.stderr}")
    (old / "staged.txt").write_text("staged\n")
    git_add = subprocess.run(
        ["git", "add", "staged.txt"], cwd=old, capture_output=True, text=True
    )
    if git_add.returncode != 0:
        raise RuntimeError(f"git add failed: {git_add.stderr}")

    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(old)
            os.execvpe(binary, [binary, "-t", thread], env)
        probe.set_size(master, 120, 34)
        transcript = bytearray()
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 2.0, transcript)
        target = new.resolve()
        os.write(master, f"/move {target}\r".encode())
        deadline = time.time() + timeout
        screen = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            parsed = probe.Screen(120, 34)
            parsed.feed(bytes(transcript).decode("utf-8", "replace"))
            screen = "\n".join(parsed.lines())
            if "moved thread to" in screen:
                break
            time.sleep(0.1)
        probe.pump(master, 0.4, transcript)
        (evidence / "move-screen.txt").write_text(screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None

        con = sqlite3.connect(db)
        cwd = con.execute("select cwd from threads where id = ?", (thread,)).fetchone()[0]
        sessions = con.execute(
            "select provider from provider_sessions where thread_id = ?", (thread,)
        ).fetchall()
        con.close()
        staged = subprocess.run(
            ["git", "diff", "--cached", "--name-only"],
            cwd=old,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        result = {
            "thread": thread,
            "exit_code": exit_code,
            "stored_cwd": cwd,
            "expected_cwd": str(target),
            "remaining_sessions": sessions,
            "staged": staged,
            "notice": "moved thread to" in screen,
            "passed": (
                exit_code == 0
                and cwd == str(target)
                and sessions == []
                and "staged.txt" in staged
                and "moved thread to" in screen
            ),
        }
        if not result["passed"]:
            result["screen"] = screen
        return result
    finally:
        if pid is not None:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except OSError:
                pass
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"move-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence)
    except Exception as error:  # noqa: BLE001
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
