#!/usr/bin/env python3
"""Prove `/worktrees` renders the managed-worktree report in the real TUI.

The probe seeds an isolated BATON_HOME with one managed folder that is not a
git worktree, drives the real TUI through a PTY, and requires the report row,
the state label, the absolute path, and the root line. It spends no tokens and
touches no real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(binary: str, timeout: float, evidence: Path) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-worktrees-report-home-"))
    managed = home / "worktrees" / "run-probe" / "task-probe"
    managed.mkdir(parents=True)
    cwd = Path(tempfile.mkdtemp(prefix="baton-worktrees-report-cwd-"))
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(binary, [binary], env)
        probe.set_size(master, 120, 34)
        transcript = bytearray()

        def screen_text() -> str:
            screen = probe.Screen(120, 34)
            screen.feed(bytes(transcript).decode("utf-8", "replace"))
            return "\n".join(screen.lines())

        if not probe.wait_for(master, "Ask anything", 20, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 1.0, transcript)
        os.write(master, b"/worktrees\r")
        needed = [
            "worktrees | 1 | ",
            "↑↓ select",
            "enter new thread",
            "s switch",
            "c clean",
            "esc close",
            "worktree task-probe",
            "not a git worktree",
            str(managed),
        ]
        deadline = time.time() + timeout
        picker_screen = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            picker_screen = screen_text()
            if all(needle in picker_screen for needle in needed):
                break
            time.sleep(0.1)
        (evidence / "worktrees-picker-screen.txt").write_text(picker_screen + "\n")
        os.write(master, b"c")
        clean_needed = ["skipped ", "not a valid worktree"]
        clean_deadline = time.time() + timeout
        cleaned = ""
        while time.time() < clean_deadline:
            probe.pump(master, 0.1, transcript)
            cleaned = screen_text()
            if all(needle in cleaned for needle in clean_needed):
                break
        (evidence / "worktrees-clean-screen.txt").write_text(cleaned + "\n")
        os.write(master, b"\r")
        probe.pump(master, 1.2, transcript)
        after = screen_text()
        after_needed = [
            "new thread in task-probe, unsaved until you send a message",
            "worktrees/run-probe/task-probe",
        ]
        (evidence / "worktrees-new-thread-screen.txt").write_text(after + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None
        missing = [needle for needle in needed if needle not in picker_screen]
        missing += [needle for needle in clean_needed if needle not in cleaned]
        missing += [needle for needle in after_needed if needle not in after]
        return {
            "picker_screen": picker_screen,
            "clean_screen": cleaned,
            "new_thread_screen": after,
            "needed": needed + clean_needed + after_needed,
            "missing": missing,
            "exit_code": exit_code,
            "passed": exit_code == 0 and not missing,
        }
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
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(cwd, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"worktrees-report-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps({key: value for key, value in result.items() if key != "screen"}, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
