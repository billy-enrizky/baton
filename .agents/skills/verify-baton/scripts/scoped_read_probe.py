#!/usr/bin/env python3
"""Prove a project-scoped grant cannot read status or messages of another project."""

from __future__ import annotations

import os
import pty
import re
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()


def run_new(home: Path, cwd: Path, title: str) -> None:
    subprocess.run(
        [str(BINARY), "new", title, "-C", str(cwd)],
        env={**os.environ, "BATON_HOME": str(home)},
        check=True,
        capture_output=True,
    )


def thread_ids(home: Path) -> dict[str, str]:
    db = sqlite3.connect(home / "baton.sqlite")
    rows = db.execute("select id, title from threads").fetchall()
    db.close()
    return {title: thread_id for thread_id, title in rows}


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-scoped-read-"))
    home = root / "home"
    inside = root / "inside"
    outside = root / "outside"
    for path in (home, inside, outside):
        path.mkdir()
    run_new(home, inside, "inside")
    run_new(home, outside, "outside")
    ids = thread_ids(home)

    env = {**os.environ, "BATON_HOME": str(home), "TERM": "xterm-256color"}
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(root)
        os.execvpe(str(BINARY), [str(BINARY), "serve"], env)
    set_size(master, 120, 40)
    transcript = bytearray()
    deadline = time.time() + 15
    while b"host ready" not in bytes(transcript):
        pump(master, 0.1, transcript)
        if time.time() > deadline:
            raise SystemExit("host did not become ready")

    def pair_and_read_url(command: str, start: int) -> tuple[str, int]:
        os.write(master, (command + "\r").encode())
        deadline = time.time() + 15
        while True:
            pump(master, 0.1, transcript)
            match = re.search(rb"baton://local#[^\s\x1b]+", bytes(transcript)[start:])
            if match:
                return match.group(0).decode(), start + match.end()
            if time.time() > deadline:
                raise SystemExit("pair did not print a URL")
            time.sleep(0.05)

    url, cursor = pair_and_read_url(f"pair --scope read --project {inside}", 0)

    def attach(*args: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [str(BINARY), "attach", "--url", url, *args],
            env=env,
            capture_output=True,
            text=True,
        )

    checks = {}
    denied = attach("--thread", ids["outside"], "--messages")
    checks["outside messages denied"] = (
        denied.returncode != 0 and "not_permitted" in (denied.stdout + denied.stderr)
    )
    denied_status = attach("--thread", ids["outside"])
    checks["outside status denied"] = (
        denied_status.returncode != 0
        and "not_permitted" in (denied_status.stdout + denied_status.stderr)
    )
    allowed = attach("--thread", ids["inside"], "--messages")
    checks["inside messages allowed"] = allowed.returncode == 0, allowed.stdout + allowed.stderr
    host = attach("--json")
    checks["host status counts the allowed project only"] = (
        host.returncode == 0 and '"threads": 1' in host.stdout, host.stdout + host.stderr
    )
    allowed_status = attach("--thread", ids["inside"])
    checks["inside status allowed"] = allowed_status.returncode == 0
    scoped_threads = attach("--threads")
    checks["scoped threads list only the inside thread"] = (
        scoped_threads.returncode == 0
        and ids["inside"][:8] in scoped_threads.stdout
        and ids["outside"][:8] not in scoped_threads.stdout,
        scoped_threads.stdout + scoped_threads.stderr,
    )
    open_url, cursor = pair_and_read_url("pair --scope read", cursor)
    open_threads = subprocess.run(
        [str(BINARY), "attach", "--url", open_url, "--threads"],
        env=env,
        capture_output=True,
        text=True,
    )
    checks["open threads list both"] = (
        open_threads.returncode == 0
        and ids["inside"][:8] in open_threads.stdout
        and ids["outside"][:8] in open_threads.stdout,
        open_threads.stdout + open_threads.stderr,
    )

    try:
        os.write(master, b"\x03")
        time.sleep(0.2)
    except OSError:
        pass
    reap(pid, 5)

    evidence = Path("local_docs/verification/evidence") / f"scoped-read-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "host.txt").write_text(bytes(transcript).decode("utf-8", "replace"))
    summary = {name: (value[0] if isinstance(value, tuple) else value) for name, value in checks.items()}
    (evidence / "summary.json").write_text(str(summary))
    print(summary)
    print(denied.stdout + denied.stderr)
    return 0 if all(summary.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
