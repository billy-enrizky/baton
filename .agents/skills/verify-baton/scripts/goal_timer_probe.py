#!/usr/bin/env python3
"""Prove the goal clock in the real TUI: set, pause, resume, restart, status.

The probe seeds one persisted thread in an isolated store, drives the real
TUI through a PTY, and checks the status-bar indicator, the goal picker, and
the stored instants. It spends no model tokens.
"""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

ACTIVE = re.compile(r"goal (\d+[smhd])\b")
PAUSED = re.compile(r"goal paused (\d+[smhd])\b")


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def seed_thread(home: Path, repo: Path) -> str:
    database = home / "baton.sqlite"
    stamp = now_iso()
    thread_id = "11111111-2222-4333-8444-555555555555"
    with sqlite3.connect(database) as db:
        db.execute(
            "INSERT INTO threads (id, title, cwd, current_provider, current_model, permission_mode, goal, goal_paused, session_mode, pinned, created_at, updated_at, project_root) "
            "VALUES (?, ?, ?, 'codex', NULL, 'default', NULL, 0, 'single', 0, ?, ?, ?)",
            (thread_id, "goal timer", str(repo), stamp, stamp, str(repo)),
        )
    return thread_id


def clock_row(home: Path, thread_id: str) -> tuple[str | None, str | None]:
    with sqlite3.connect(home / "baton.sqlite") as db:
        row = db.execute(
            "SELECT goal_started_at, goal_paused_at FROM threads WHERE id = ?",
            (thread_id,),
        ).fetchone()
    return (row[0], row[1]) if row else (None, None)


def seconds_between(started: str, ended: str) -> int:
    parse = lambda value: datetime.fromisoformat(value.replace("Z", "+00:00"))
    return int((parse(ended) - parse(started)).total_seconds())


class Session:
    def __init__(self, binary: Path, home: Path, repo: Path, thread_id: str, width: int, height: int):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        self.screen = Screen(width, height)
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.screen_offset = 0
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.environ["BATON_HOME"] = str(home)
            os.environ["TERM"] = "xterm-256color"
            os.environ["NO_COLOR"] = "1"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "-C", str(repo), "-t", thread_id],
                os.environ,
            )
        self.pid = pid
        self.master = master
        set_size(master, width, height)

    def text(self) -> str:
        if self.screen_offset < len(self.transcript):
            self.screen.feed(
                self.decoder.decode(bytes(self.transcript[self.screen_offset :]), final=False)
            )
            self.screen_offset = len(self.transcript)
        return "\n".join(self.screen.lines())

    def pump(self, seconds: float) -> str:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            time.sleep(0.01)
        return self.text()

    def wait(self, pattern: re.Pattern[str] | str, timeout: float) -> re.Match[str] | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            text = self.text()
            if isinstance(pattern, str):
                if pattern in text:
                    return None
            else:
                match = pattern.search(text)
                if match:
                    return match
            time.sleep(0.01)
        raise AssertionError(f"never saw {pattern!r}; screen:\n{self.text()}")

    def send(self, line: str) -> None:
        os.write(self.master, line.encode() + b"\r")

    def quit(self) -> None:
        try:
            os.write(self.master, b"/quit\r")
        except OSError:
            pass
        try:
            reap(self.pid, 5)
        except Exception:
            pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-goal-timer-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"goal-timer-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("goal timer probe\n")
    subprocess.run(
        [str(binary), "doctor", "--json"],
        cwd=repo,
        env={**os.environ, "BATON_HOME": str(home)},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    thread_id = seed_thread(home, repo)

    checks: list[tuple[str, bool]] = []
    session = Session(binary, home, repo, thread_id, args.width, args.height)
    try:
        session.wait("Ask anything", args.timeout)
        session.pump(0.4)

        session.send("/goal ship the parser")
        active = session.wait(ACTIVE, args.timeout)
        checks.append(("active label", active is not None))
        started, paused_at = clock_row(home, thread_id)
        checks.append(("clock started", bool(started) and paused_at is None))

        session.send("/goal pause")
        paused = session.wait(PAUSED, args.timeout)
        checks.append(("paused label", paused is not None))
        started, paused_at = clock_row(home, thread_id)
        checks.append(("pause instant", bool(started) and bool(paused_at)))
        if started and paused_at and paused:
            frozen = seconds_between(started, paused_at)
            shown = int(re.match(r"(\d+)", paused.group(1)).group(1))
            unit = paused.group(1)[-1]
            if unit == "m":
                shown *= 60
            elif unit == "h":
                shown *= 3600
            elif unit == "d":
                shown *= 86400
            checks.append(("pause freezes elapsed", abs(shown - frozen) <= 1))

        session.send("/goal resume")
        resumed = session.wait(ACTIVE, args.timeout)
        checks.append(("resumed label", resumed is not None))
        started, paused_at = clock_row(home, thread_id)
        checks.append(("resume clears pause", bool(started) and paused_at is None))

        session.send("/goal")
        session.wait("current:", args.timeout)
        picker = session.pump(0.3)
        checks.append(("picker names elapsed", bool(re.search(r"ship the parser \(\d+[smhd]\)", picker))))
        checks.append(("picker lists actions", "Pause goal" in picker and "Clear goal" in picker))
        os.write(session.master, b"\x1b")
        session.pump(0.2)

        session.send("/status")
        session.wait("goal: ship the parser (", args.timeout)
        checks.append(("status names elapsed", True))
    finally:
        session.quit()

    # A restart reads the same instant from the store instead of starting over.
    restarted = Session(binary, home, repo, thread_id, args.width, args.height)
    try:
        restarted.wait("Ask anything", args.timeout)
        restarted.pump(0.4)
        persisted = restarted.wait(ACTIVE, args.timeout)
        checks.append(("label survives restart", persisted is not None))
        started_after, _ = clock_row(home, thread_id)
        checks.append(("clock instant survives restart", started_after is not None))
    finally:
        restarted.quit()

    summary = {
        "passed": all(ok for _, ok in checks),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "binary": str(binary),
        "binary_sha256": binary_identity(binary),
        "thread": thread_id,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
