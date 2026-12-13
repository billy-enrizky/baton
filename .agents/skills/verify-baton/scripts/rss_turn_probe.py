#!/usr/bin/env python3
"""Measure TUI RSS through a real provider turn and prove no process survives quit."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

BUDGET_BYTES = 200 * 1024 * 1024
PROMPT = "Reply with exactly the text RSS DONE and nothing else. Do not use tools."


def rss_bytes(pid: int) -> int | None:
    output = subprocess.run(
        ["ps", "-p", str(pid), "-o", "rss="], capture_output=True, text=True
    )
    if output.returncode != 0:
        return None
    text = output.stdout.strip()
    return int(text) * 1024 if text.isdigit() else None


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-rss-turn-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=workdir, check=True)
    (workdir / "README.md").write_text("# rss turn probe\n")
    subprocess.run(["git", "add", "."], cwd=workdir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=workdir, check=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single"],
            {
                **os.environ,
                "BATON_HOME": str(home),
                "TERM": "xterm-256color",
                "VISUAL": "/bin/true",
                "EDITOR": "/bin/true",
            },
        )
    width, height = 120, 36
    set_size(master, width, height)
    transcript = bytearray()

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, width, height):
                return True
        return False

    checks = {}
    idle = None
    peak = 0
    try:
        assert wait_for("Ask anything", 20), "composer"
        time.sleep(1)
        idle = rss_bytes(pid)
        for ch in PROMPT:
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        deadline = time.time() + 120
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            sample = rss_bytes(pid)
            if sample:
                peak = max(peak, sample)
            if "RSS DONE" in screen_text(transcript, width, height):
                break
        checks["real turn completed"] = "RSS DONE" in screen_text(transcript, width, height)
        checks["idle rss under budget"] = idle is not None and idle < BUDGET_BYTES
        checks["turn peak under budget"] = peak > 0 and peak < BUDGET_BYTES
    finally:
        try:
            # Let the final answer settle before the quit key, and send the
            # command as one write so the slash suggestion list cannot swallow
            # the Enter.
            time.sleep(0.3)
            os.write(master, b"/quit\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 10)

    db = sqlite3.connect(home / "baton.sqlite")
    rows = db.execute("select pid, provider, command from provider_processes").fetchall()
    db.close()
    tracked = len(rows)
    alive = []
    for row in rows:
        probe = subprocess.run(["ps", "-p", str(row[0]), "-o", "pid="], capture_output=True, text=True)
        alive.append(probe.returncode == 0 and bool(probe.stdout.strip()))
    checks["no provider process row survives quit"] = tracked == 0
    summary = {
        "idle_rss_bytes": idle,
        "turn_peak_rss_bytes": peak,
        "budget_bytes": BUDGET_BYTES,
        "tracked_after_quit": tracked,
        "tui_exit_code": exit_code,
        "surviving_rows": rows,
        "surviving_alive": alive,
        "checks": checks,
    }
    evidence = Path("local_docs/verification/evidence") / f"rss-turn-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    (evidence / "screen.txt").write_text(screen_text(transcript, width, height))
    (Path("local_docs/verification/evidence") / "rss-turn-probe-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
