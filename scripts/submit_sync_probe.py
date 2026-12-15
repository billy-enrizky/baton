#!/usr/bin/env python3
"""Measure Enter to the first running frame when the same harness lost its session."""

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


def run(binary: str, timeout: float, max_ms: int, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-submit-sync-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    real_git = shutil.which("git")
    if real_git is None:
        raise RuntimeError("git is not on PATH")
    git = bin_dir / "git"
    git.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = "status" ]; then sleep 5; fi\n'
        f'exec "{real_git}" "$@"\n'
    )
    git.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        'case "$1" in --version|-V) echo "codex 0.0.0"; exit 0;; esac\n'
        "sleep 30\n"
    )
    codex.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(bin_dir) + os.pathsep + env.get("PATH", "")
    created = subprocess.run(
        [binary, "new", "submit-sync-proof", "-C", str(repo)],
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
        "insert into messages(thread_id,turn,role,provider,model,text,created_at) values(?,?,?,?,?,?,?)",
        (thread, 1, "user", "codex", None, "older question", "2026-12-07T00:00:00Z"),
    )
    con.execute(
        "insert into messages(thread_id,turn,role,provider,model,text,created_at) values(?,?,?,?,?,?,?)",
        (thread, 1, "assistant", "codex", None, "older answer", "2026-12-07T00:00:01Z"),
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
        probe.set_size(master, 120, 34)
        transcript = bytearray()
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 1.0, transcript)

        sent = time.monotonic()
        os.write(master, b"next\r")
        thinking_at = None
        handoff_at = None
        feedback_kind = None
        deadline = sent + 7.0
        final = ""
        while time.monotonic() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            final = rendered(transcript, 120, 34)
            now = time.monotonic()
            if thinking_at is None and "Thinking" in final:
                thinking_at = now
                feedback_kind = "thinking"
            if handoff_at is None and "handoff preview" in final:
                handoff_at = now
                feedback_kind = "handoff"
            if thinking_at is not None or handoff_at is not None:
                break
            time.sleep(0.03)
        payload_at = None
        if handoff_at is not None:
            # The preview frame paints first; the exact payload replaces the
            # placeholder when the off-thread build finishes.
            payload_deadline = sent + 15.0
            while time.monotonic() < payload_deadline:
                data = probe.read_available(master)
                if data:
                    transcript.extend(data)
                final = rendered(transcript, 120, 34)
                if (
                    "preparing the handoff payload" not in final
                    and "baton context handoff" in final
                ):
                    payload_at = time.monotonic()
                    break
                time.sleep(0.03)
        probe.pump(master, 0.2, transcript)
        final = rendered(transcript, 120, 34)
        (evidence / "screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        os.write(master, b"\x1b")
        probe.pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 3)
        pid = None

        feedback_at = thinking_at or handoff_at
        result = {
            "thread": thread,
            "exit_code": exit_code,
            "thinking_ms": round((thinking_at - sent) * 1000) if thinking_at else None,
            "handoff_ms": round((handoff_at - sent) * 1000) if handoff_at else None,
            "payload_ms": round((payload_at - sent) * 1000) if payload_at else None,
            "feedback_kind": feedback_kind,
            "budget_ms": max_ms,
            # The fake harness sleeps for 30 s, so a forced cleanup is
            # expected. The measured transition is the assertion: the first
            # frame must arrive inside the budget, whether it is a thinking
            # state or the handoff preview.
            "passed": (
                feedback_at is not None
                and (feedback_at - sent) * 1000 <= max_ms
                and (handoff_at is None or payload_at is not None)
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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--max-ms", type=int, default=1000)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"submit-sync-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, args.max_ms, evidence)
    except Exception as error:  # noqa: BLE001
        result = {"passed": False, "error": str(error)}
    result["binary"] = probe.binary_identity(Path(binary))
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
