#!/usr/bin/env python3
"""Prove `/worktrees` `c` removes a real clean task folder in the TUI.

The probe creates a one-repository task folder through the installed CLI,
opens the real TUI against the same BATON_HOME, presses `c` on the picker row,
and requires the removal notice and the absent folder. It spends no tokens.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)


def run(binary: str, timeout: float, evidence: Path) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-worktrees-clean-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-worktrees-clean-repo-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-worktrees-clean-cwd-"))
    pid = None
    master = None
    try:
        git(repo, "init", "-q")
        git(repo, "config", "user.email", "probe@example.com")
        git(repo, "config", "user.name", "probe")
        (repo / "README.md").write_text("probe\n")
        git(repo, "add", "README.md")
        git(repo, "commit", "-qm", "init")
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        created = subprocess.run(
            [
                binary,
                "worktrees",
                "create",
                "clean-probe",
                "--repo",
                str(repo),
                "--branch",
                "probe/clean",
                "--json",
            ],
            env=env,
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        if created.returncode != 0:
            raise RuntimeError(f"task folder create failed: {created.stderr}")
        record = json.loads(created.stdout)
        folder = Path(record["path"])
        if not folder.is_dir():
            raise RuntimeError(f"task folder missing after create: {folder}")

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
        picker_needed = ["worktrees | 1 |", "task folder clean-probe"]
        deadline = time.time() + timeout
        picker = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            picker = screen_text()
            if all(needle in picker for needle in picker_needed):
                break
            time.sleep(0.1)
        (evidence / "worktrees-clean-picker-screen.txt").write_text(picker + "\n")
        os.write(master, b"c")
        removed_needed = ["removed clean-probe"]
        cleaned = ""
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            cleaned = screen_text()
            if all(needle in cleaned for needle in removed_needed) and not folder.exists():
                break
            time.sleep(0.1)
        (evidence / "worktrees-clean-removed-screen.txt").write_text(cleaned + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"\x1b")
        probe.pump(master, 0.5, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None
        missing = [needle for needle in picker_needed if needle not in picker]
        missing += [needle for needle in removed_needed if needle not in cleaned]
        return {
            "created_path": str(folder),
            "folder_exists": folder.exists(),
            "picker_screen": picker,
            "removed_screen": cleaned,
            "needed": picker_needed + removed_needed,
            "missing": missing,
            "exit_code": exit_code,
            "passed": exit_code == 0 and not missing and not folder.exists(),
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
        shutil.rmtree(repo, ignore_errors=True)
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
    evidence = Path(args.evidence_dir) / f"worktrees-clean-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(
        json.dumps(
            {key: value for key, value in result.items() if not key.endswith("_screen")},
            indent=2,
        )
    )
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
