#!/usr/bin/env python3
"""Prove picker editors share the composer's ctrl+w and ctrl+u line edits.

The probe opens `/model`, chooses the first harness, types a two-word filter,
deletes the last word with ctrl+w, then clears the rest with ctrl+u. The model
picker header shows the live filter, so the rendered screen is the proof.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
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
    root = Path(tempfile.mkdtemp(prefix="baton-picker-edit-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(json.dumps({"defaultMode": "single"}))
    fake = bin_dir / "codex"
    fake.write_text("#!/bin/sh\ncase \"$1\" in --version|-V) echo 'codex 0.0.0';; esac\nexit 0\n")
    fake.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(bin_dir) + os.pathsep + env.get("PATH", "")
    created = subprocess.run(
        [binary, "new", "picker-edit-probe", "--provider", "codex", "-C", str(repo)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    import sqlite3

    con = sqlite3.connect(home / "baton.sqlite")
    thread = con.execute("select id from threads limit 1").fetchone()[0]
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
        probe.pump(master, 0.8, transcript)
        os.write(master, b"/model\r")
        wait_screen(master, transcript, "choose harness", timeout)
        # The view-transition guard swallows the first Enter after a picker
        # opens; a down/up pair ends the guard without changing the choice.
        os.write(master, b"\x1b[B\x1b[A")
        probe.pump(master, 0.2, transcript)
        os.write(master, b"\r")
        wait_screen(master, transcript, "type to filter", timeout)
        os.write(master, b"alpha beta")
        wait_screen(master, transcript, 'filter "alpha beta"', timeout)
        os.write(master, b"\x17")
        wait_screen(master, transcript, 'filter "alpha "', timeout)
        os.write(master, b"\x15")
        wait_screen(master, transcript, "type to filter", timeout)
        final = rendered(transcript)
        (evidence / "picker-line-edit-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"\x1b")
        probe.pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.6, transcript)
        probe.reap(pid, 5)
        pid = None
        return {"ok": True, "binary": binary, "evidence": str(evidence)}
    finally:
        if pid is not None:
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
            probe.reap(pid, 3)
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".local/bin/baton"))
    parser.add_argument("--timeout", type=float, default=45.0)
    parser.add_argument("--evidence-dir", default="")
    args = parser.parse_args()
    evidence = (
        Path(args.evidence_dir)
        if args.evidence_dir
        else Path("local_docs/verification/evidence") / f"picker-line-edit-{int(time.time())}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    print(json.dumps(run(args.binary, args.timeout, evidence), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
