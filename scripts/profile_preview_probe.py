#!/usr/bin/env python3
"""Prove a same-harness profile switch opens the handoff preview in the real TUI."""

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
    root = Path(tempfile.mkdtemp(prefix="baton-profile-preview-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"profiles": {"codex": {"work": {}, "personal": {}}}})
    )
    codex = bin_dir / "codex"
    codex.write_text("#!/bin/sh\ncase \"$1\" in --version|-V) echo 'codex 0.0.0';; esac\nexit 0\n")
    codex.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(bin_dir) + os.pathsep + env.get("PATH", "")
    created = subprocess.run(
        [binary, "new", "profile-preview", "-C", str(repo)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    db = home / "baton.sqlite"
    con = sqlite3.connect(db)
    thread = con.execute("select id from threads limit 1").fetchone()[0]
    stamp = "2026-12-07T00:00:00Z"
    con.execute(
        "insert into messages(thread_id,turn,role,provider,model,text,created_at) values(?,?,?,?,?,?,?)",
        (thread, 1, "user", "codex", None, "older question", stamp),
    )
    con.execute(
        "insert into messages(thread_id,turn,role,provider,model,text,created_at) values(?,?,?,?,?,?,?)",
        (thread, 1, "assistant", "codex", None, "older answer", stamp),
    )
    con.execute(
        "insert into turns(thread_id,turn,provider,model,profile,phase,error,provider_turn_id,started_at,ended_at,owner_pid,owner_start,owner_grant_id) values(?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (thread, 1, "codex", None, "work", "completed", None, None, stamp, stamp, None, None, None),
    )
    con.execute(
        "insert into thread_profiles(thread_id,provider,profile,updated_at) values(?,?,?,?)",
        (thread, "codex", "personal", stamp),
    )
    con.commit()
    con.close()

    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.execvpe(binary, [binary, "-t", thread], env)
        probe.set_size(master, 120, 40)
        transcript = bytearray()
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 1.0, transcript)
        os.write(master, b"next\r")
        deadline = time.time() + timeout
        preview = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            preview = rendered(transcript, 120, 40)
            if "handoff preview" in preview:
                break
            time.sleep(0.1)
        (evidence / "preview-screen.txt").write_text(preview + "\n")
        if "handoff preview" not in preview:
            raise RuntimeError(f"profile switch did not open the preview: {preview[-800:]}")
        if "go to codex" not in preview:
            raise RuntimeError("the preview did not name the target harness")

        os.write(master, b"\x1b")
        probe.pump(master, 0.5, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 1.5, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None
        result = {
            "thread": thread,
            "exit_code": exit_code,
            "preview": True,
            "target_named": True,
            "passed": True,
        }
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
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
    evidence = Path(args.evidence_dir) / f"profile-preview-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence)
    except Exception as error:  # noqa: BLE001
        result = {"passed": False, "error": str(error)}
    result["binary"] = probe.binary_identity(Path(binary))
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
