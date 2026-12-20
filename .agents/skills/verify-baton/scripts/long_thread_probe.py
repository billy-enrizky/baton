#!/usr/bin/env python3
"""Prove a long thread opens on its newest page and loads older pages at the top.

Seeds one thread with many stored messages, drives the real TUI, and records
the first-paint time and resident memory. The top-edge checks prove the page
boundary: the first screen names the newest message, the hint says older
messages are available, and repeated Up presses load older pages. No model
tokens are spent.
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

THREAD_ID = "22222222-3333-4444-8555-666666666666"


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def seed(home: Path, repo: Path, count: int) -> None:
    stamp = now_iso()
    with sqlite3.connect(home / "baton.sqlite") as db:
        db.execute(
            "INSERT INTO threads (id, title, cwd, current_provider, current_model, permission_mode, goal, goal_paused, session_mode, pinned, created_at, updated_at, project_root) "
            "VALUES (?, 'history paging', ?, 'codex', NULL, 'default', NULL, 0, 'single', 0, ?, ?, ?)",
            (THREAD_ID, str(repo), stamp, stamp, str(repo)),
        )
        filler = "lorem ipsum dolor sit amet consectetur adipiscing elit " * 2
        rows = [
            (
                THREAD_ID,
                1,
                "user" if index % 2 else "assistant",
                "codex",
                None,
                f"msg-{index:05d} {filler}",
                stamp,
            )
            for index in range(1, count + 1)
        ]
        db.executemany(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            rows,
        )


def rss_bytes(pid: int) -> int | None:
    try:
        out = subprocess.check_output(
            ["ps", "-o", "rss=", "-p", str(pid)], text=True, stderr=subprocess.DEVNULL
        )
    except subprocess.SubprocessError:
        return None
    try:
        return int(out.strip()) * 1024
    except ValueError:
        return None


class Session:
    def __init__(self, binary: Path, home: Path, repo: Path, width: int, height: int):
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
                [str(binary), "--yolo", "-C", str(repo), "-t", THREAD_ID],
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

    def wait(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle in self.text():
                return True
            time.sleep(0.01)
        return False

    def pump(self, seconds: float) -> str:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            time.sleep(0.01)
        return self.text()

    def key(self, name: str) -> None:
        codes = {
            "home": b"\x1b[H",
            "end": b"\x1b[F",
            "up": b"\x1b[A",
            "pageup": b"\x1b[5~",
        }
        os.write(self.master, codes[name])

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
    parser.add_argument("--count", type=int, default=5000)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--budget-first-paint", type=float, default=1000.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-long-thread-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"long-thread-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("long thread probe\n")
    subprocess.run(
        [str(binary), "doctor", "--json"],
        cwd=repo,
        env={**os.environ, "BATON_HOME": str(home)},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    seed(home, repo, args.count)

    newest = f"msg-{args.count:05d}"
    session = Session(binary, home, repo, args.width, args.height)
    started = time.perf_counter()
    checks: list[tuple[str, bool]] = []
    try:
        shown = session.wait(newest, args.timeout)
        first_paint_ms = (time.perf_counter() - started) * 1000.0
        checks.append(("newest message on the first screen", shown))
        checks.append(("first paint under budget", first_paint_ms <= args.budget_first_paint))
        # The first frame can land a moment before the composer owns the
        # keyboard; wait for the composer, then settle.
        session.wait("Ask anything", args.timeout)
        session.pump(1.0)
        rss = rss_bytes(session.pid)

        # Home reaches the top of the loaded page; the hint names the rest.
        session.key("home")
        session.pump(0.5)
        screen = session.text()
        checks.append(("home reaches the loaded top", "lines above" in screen))
        checks.append(
            ("hint names older messages", "press Up at the top to load" in screen)
        )

        # Up at the top loads one page above and lands on its oldest message.
        # Each key gets one painted frame to settle before the next one.
        expected = f"msg-{args.count - 399:05d}"
        session.key("up")
        session.pump(0.8)
        checks.append((f"one page above is reachable ({expected})", expected in session.text()))
        checks.append(
            ("hint stays while pages remain", "press Up at the top to load" in session.text())
        )

        # Three more pages walk the window back 800 messages in total.
        for _ in range(3):
            session.key("up")
            session.pump(0.8)
        deeper = f"msg-{args.count - 999:05d}"
        checks.append((f"four pages above are reachable ({deeper})", deeper in session.text()))

        # The bottom still shows the newest message after paging.
        session.key("end")
        checks.append(("newest message still reachable", session.wait(newest, 5.0)))
    finally:
        session.quit()

    summary = {
        "passed": all(ok for _, ok in checks),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "messages": args.count,
        "first_paint_ms": round(first_paint_ms, 2),
        "rss_bytes": rss,
        "binary": str(binary),
        "binary_identity": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
