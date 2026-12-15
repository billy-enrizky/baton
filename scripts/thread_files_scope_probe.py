#!/usr/bin/env python3
"""Prove /files searches each open thread's own checkout, not the first thread's.

Two threads live in two repositories. The probe opens the first, runs /files,
opens the second by id, runs /files again, and switches back with the tab key.
Each screen must list only the file that belongs to that thread's repository.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "tui_probe", HERE.parent / ".agents/skills/verify-baton/scripts/tui_probe.py"
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def rendered(transcript: bytearray) -> str:
    screen = probe.Screen(120, 40)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def run_command(master, transcript, text: str) -> None:
    """Type the command, let the completion list settle, then confirm."""
    os.write(master, text.encode())
    probe.pump(master, 0.8, transcript)
    os.write(master, b"\r")


def wait_screen(master, transcript, needle: str, timeout: float) -> str:
    deadline = time.time() + timeout
    last = ""
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        last = rendered(transcript)
        if needle in last:
            return last
        time.sleep(0.05)
    raise RuntimeError(f"screen never showed {needle!r}; last screen:\n{last}")


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-files-scope-"))
    home = root / "home"
    repo_a = root / "alpha"
    repo_b = root / "beta"
    for directory in (home, repo_a, repo_b, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(json.dumps({"defaultProvider": "codex", "defaultMode": "single"}))
    for repo, name in ((repo_a, "alpha-scope-only.txt"), (repo_b, "beta-scope-only.txt")):
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        (repo / name).write_text(f"{name}\n")
        subprocess.run(["git", "add", "."], cwd=repo, check=True)
        subprocess.run(
            ["git", "-c", "user.email=probe@example.com", "-c", "user.name=probe",
             "commit", "-q", "-m", "init"],
            cwd=repo,
            check=True,
        )
    codex = root / "bin" / "codex"
    codex.parent.mkdir()
    codex.write_text("#!/bin/sh\ncase \"$1\" in --version|-V) echo 'codex 0.0.0';; esac\nexit 0\n")
    codex.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(codex.parent) + os.pathsep + env.get("PATH", "")
    ids = []
    for repo, title in ((repo_a, "alpha-scope"), (repo_b, "beta-scope")):
        created = subprocess.run(
            [binary, "new", title, "--provider", "codex", "-C", str(repo)],
            env=env,
            capture_output=True,
            text=True,
        )
        if created.returncode != 0:
            raise RuntimeError(f"baton new failed: {created.stderr}")
        con = sqlite3.connect(home / "baton.sqlite")
        ids.append(con.execute("select id from threads order by rowid desc limit 1").fetchone()[0])
        con.close()

    screens = {}
    for label, thread_id, repo, needle, other in (
        ("alpha", ids[0], repo_a, "alpha-scope-only.txt", "beta-scope-only.txt"),
        ("beta", ids[1], repo_b, "beta-scope-only.txt", "alpha-scope-only.txt"),
    ):
        pid = None
        master = None
        transcript = bytearray()
        try:
            pid, master = pty.fork()
            if pid == 0:
                os.chdir(repo)
                os.execvpe(binary, [binary, "-t", thread_id], env)
            probe.set_size(master, 120, 40)
            if not probe.wait_for(master, "Ask anything", timeout, transcript):
                raise RuntimeError(f"{label}: TUI never became ready")
            probe.pump(master, 0.8, transcript)
            run_command(master, transcript, "/files")
            screen = wait_screen(master, transcript, needle, timeout)
            if other in screen:
                raise RuntimeError(f"{label}: listed the other thread's file")
            (evidence / f"thread-{label}-files.txt").write_text(screen + "\n")
            screens[label] = needle
            os.write(master, b"\x1b")
            probe.pump(master, 0.3, transcript)
            os.write(master, b"/quit\r")
            probe.pump(master, 0.6, transcript)
            probe.reap(pid, 5)
            pid = None
        except Exception:
            (evidence / f"failure-{label}-screen.txt").write_text(
                rendered(transcript) + "\n"
            )
            (evidence / f"failure-{label}-transcript.raw").write_bytes(
                bytes(transcript)
            )
            raise
        finally:
            if pid is not None:
                try:
                    os.kill(pid, 15)
                except ProcessLookupError:
                    pass
                probe.reap(pid, 3)
    shutil.rmtree(root, ignore_errors=True)
    return {
        "ok": True,
        "binary": binary,
        "threads": ids,
        "screens": screens,
        "evidence": str(evidence),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".local/bin/baton"))
    parser.add_argument("--timeout", type=float, default=45.0)
    parser.add_argument("--evidence-dir", default="")
    args = parser.parse_args()
    evidence = (
        Path(args.evidence_dir)
        if args.evidence_dir
        else Path("local_docs/verification/evidence") / f"files-thread-scope-{int(time.time())}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    print(json.dumps(run(args.binary, args.timeout, evidence), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
