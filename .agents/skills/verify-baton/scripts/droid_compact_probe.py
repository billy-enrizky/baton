#!/usr/bin/env python3
"""Prove the Droid compaction side channel in the real TUI.

Seeds a thread for a configured agent named droid, points its command at a
fake stream-jsonrpc script, opens /compact, chooses the native row, and
checks that the script receives droid.load_session before
droid.compact_session and that the TUI reports the finished compaction. It
spends no model tokens.
"""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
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


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")


def seed_thread(home: Path, repo: Path) -> str:
    database = home / "baton.sqlite"
    stamp = now_iso()
    thread_id = "22222222-3333-4444-8555-666666666666"
    with sqlite3.connect(database) as db:
        db.execute(
            "INSERT INTO threads (id, title, cwd, current_provider, current_model, permission_mode, goal, goal_paused, session_mode, pinned, created_at, updated_at, project_root) "
            "VALUES (?, ?, ?, 'droid', NULL, 'default', NULL, 0, 'single', 0, ?, ?, ?)",
            (thread_id, "droid compact probe", str(repo), stamp, stamp, str(repo)),
        )
        db.execute(
            "INSERT INTO provider_sessions (thread_id, provider, native_session_id, model, rollout_path, updated_at) "
            "VALUES (?, 'droid', 'droid-session-1', NULL, NULL, ?)",
            (thread_id, stamp),
        )
    return thread_id


def write_agent(home: Path, script: Path, capture: Path) -> None:
    config = {
        "agents": {
            "droid": {
                "command": str(script),
                "args": ["exec", "--output-format", "acp"],
                "env": {"DROID_CAPTURE": str(capture)},
            }
        }
    }
    (home / "config.json").write_text(json.dumps(config, indent=2) + "\n")


def write_fake_droid(path: Path) -> None:
    path.write_text(
        """#!/bin/sh
set -eu
case " $* " in
  *" --input-format stream-jsonrpc "*)
    read -r first
    printf '%s\n' "$first" >> "$DROID_CAPTURE"
    printf '%s\n' '{"type":"response","id":"load","result":{}}'
    read -r second
    printf '%s\n' "$second" >> "$DROID_CAPTURE"
    printf '%s\n' '{"type":"response","id":"compact","result":{"removedCount":2}}'
    ;;
  *)
    read -r line
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2,"agentCapabilities":{}}}'
    ;;
esac
"""
    )
    path.chmod(0o755)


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

    def wait(self, needle: str, timeout: float) -> str:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            text = self.text()
            if needle in text:
                return text
            time.sleep(0.01)
        raise AssertionError(f"never saw {needle!r}; screen:\n{self.text()}")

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

    root = Path(tempfile.mkdtemp(prefix="baton-droid-compact-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"droid-compact-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("droid compact probe\n")
    subprocess.run(
        [str(binary), "doctor", "--json"],
        cwd=repo,
        env={**os.environ, "BATON_HOME": str(home)},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    thread_id = seed_thread(home, repo)
    capture = root / "capture.txt"
    script = root / "droid"
    write_fake_droid(script)
    write_agent(home, script, capture)

    checks: list[tuple[str, bool]] = []
    session = Session(binary, home, repo, thread_id, args.width, args.height)
    try:
        session.wait("Ask anything", args.timeout)
        session.pump(0.4)
        session.send("/compact")
        picker = session.wait("Native droid compaction", args.timeout)
        checks.append(("picker names droid", "Native droid compaction" in picker))
        checks.append(
            ("native row is enabled", "asks droid to compact its own context" in picker)
        )
        session.pump(0.4)
        os.write(session.master, b"\x1b[B")
        session.pump(0.2)
        os.write(session.master, b"\x1b[A")
        session.pump(0.2)
        for _ in range(3):
            os.write(session.master, b"\r")
            session.pump(1.1)
            if "compact | enter run" not in session.text():
                break
        deadline = time.time() + args.timeout
        finished = session.text()
        while (
            "native compaction finished" not in finished
            and "native compaction failed" not in finished
            and time.time() < deadline
        ):
            finished = session.pump(0.2)
        checks.append(("finished notice", "native compaction finished" in finished))
        requests = capture.read_text() if capture.exists() else ""
        checks.append(("load request", "droid.load_session" in requests))
        checks.append(("compact request", "droid.compact_session" in requests))
        checks.append(("session id", "droid-session-1" in requests))
        load_at = requests.find("droid.load_session")
        compact_at = requests.find("droid.compact_session")
        checks.append(("load before compact", 0 <= load_at < compact_at))
        (evidence / "screen.txt").write_text(finished + "\n")
        (evidence / "requests.txt").write_text(requests + "\n")
    finally:
        session.quit()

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
