#!/usr/bin/env python3
"""Prove a hidden split terminal follows the thread to a new directory."""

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


def rendered(transcript: bytearray, cols: int, rows: int) -> str:
    screen = probe.Screen(cols, rows)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-terminal-follow-"))
    home = root / "home"
    old = Path(tempfile.mkdtemp(prefix="bfold", dir="/tmp"))
    new = Path(tempfile.mkdtemp(prefix="bfnew", dir="/tmp"))
    home.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(json.dumps({"terminal": {"shell": "/bin/sh"}}))
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    created = subprocess.run(
        [binary, "new", "terminal-follow-proof", "-C", str(old)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    db = home / "baton.sqlite"
    con = sqlite3.connect(db)
    thread = con.execute("select id from threads limit 1").fetchone()[0]
    con.close()
    old_path = old.resolve()
    new_path = new.resolve()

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
        probe.pump(master, 1.0, transcript)

        os.write(master, b"/term --split\r")
        probe.pump(master, 1.2, transcript)
        os.write(master, b"pwd\r")
        deadline = time.time() + timeout
        before = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            before = rendered(transcript, 120, 34)
            if str(old_path) in before:
                break
            time.sleep(0.1)
        if str(old_path) not in before:
            raise RuntimeError("the terminal never printed its first directory")

        probe.set_size(master, 80, 20)
        probe.pump(master, 1.0, transcript)
        hidden = rendered(transcript, 80, 20)
        (evidence / "hidden-screen.txt").write_text(hidden + "\n")
        if "terminal hidden" not in hidden:
            raise RuntimeError("the split did not hide at 80x20")

        os.write(master, f"/move {new_path}\r".encode())
        deadline = time.time() + timeout
        moved = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            moved = rendered(transcript, 80, 20)
            if "moved thread to" in moved and "restarted the terminal" in moved:
                break
            time.sleep(0.1)
        if "restarted the terminal" not in moved:
            raise RuntimeError(f"the move did not restart the terminal: {moved[-800:]}")

        probe.set_size(master, 120, 34)
        probe.pump(master, 0.8, transcript)
        os.write(master, b"\x02")
        probe.pump(master, 0.4, transcript)
        os.write(master, b"pwd\r")
        deadline = time.time() + timeout
        final = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            final = rendered(transcript, 120, 34)
            if str(new_path) in final:
                break
            time.sleep(0.1)
        (evidence / "final-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        os.write(master, b"\x07")
        probe.pump(master, 0.4, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.8, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None

        con = sqlite3.connect(db)
        stored = con.execute("select cwd from threads where id = ?", (thread,)).fetchone()[0]
        con.close()
        result = {
            "thread": thread,
            "exit_code": exit_code,
            "stored_cwd": stored,
            "expected_cwd": str(new_path),
            "hidden": "terminal hidden" in hidden,
            "restarted": "restarted the terminal" in moved,
            "new_directory_visible": str(new_path) in final,
            "passed": (
                exit_code == 0
                and stored == str(new_path)
                and "terminal hidden" in hidden
                and "restarted the terminal" in moved
                and str(new_path) in final
            ),
        }
        if not result["passed"]:
            result["screen"] = final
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
        shutil.rmtree(old, ignore_errors=True)
        shutil.rmtree(new, ignore_errors=True)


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
    evidence = Path(args.evidence_dir) / f"terminal-follow-{int(time.time())}-{os.getpid()}"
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
