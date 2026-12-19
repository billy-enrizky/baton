#!/usr/bin/env python3
"""Prove /schedule shows the full selected prompt in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)
for _line in sys.stdin:
    break
'''

PROMPT = (
    "check the full test suite and then write a summary into the release notes file today"
)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(
    master: int,
    transcript: bytearray,
    width: int,
    height: int,
    needle: str,
    deadline: float,
) -> bool:
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def thread_id(home: Path) -> str | None:
    path = home / "baton.sqlite"
    if not path.is_file():
        return None
    try:
        connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        row = connection.execute("SELECT id FROM threads LIMIT 1").fetchone()
        connection.close()
    except sqlite3.Error:
        return None
    return row[0] if row else None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-schedule-preview-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_dir = root / "claude"
    for path in (home, project, bin_dir, claude_dir):
        path.mkdir()
    (project / "README.md").write_text("schedule preview probe\n")
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.email=test@test",
            "-c",
            "user.name=test",
            "commit",
            "-q",
            "-m",
            "init",
        ],
        cwd=project,
        check=True,
    )
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["CLAUDE_CONFIG_DIR"] = str(claude_dir)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    created = subprocess.run(
        [
            str(binary),
            "-C",
            str(project),
            "-p",
            "claude",
            "-m",
            "claude-test",
            "new",
            "probe",
        ],
        env=env,
        capture_output=True,
        text=True,
        check=True,
    )
    id_value = created.stdout.split()[2]

    evidence = Path(args.evidence_dir) / f"schedule-preview-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_dir)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "-t",
                id_value,
                "--mode",
                "single",
                "-p",
                "claude",
                "-m",
                "claude-test",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        deadline = time.time() + args.timeout
        ready = wait_for(master, transcript, args.width, args.height, "Ask anything", deadline)
        checks.append(("composer", ready))

        checks.append(("thread id", bool(id_value)))

        os.write(master, f"/schedule add {id_value[:8]}".encode())
        time.sleep(0.3)
        # The first Enter accepts the thread completion; the second submits it.
        os.write(master, b"\r")
        time.sleep(0.3)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        form = wait_for(master, transcript, args.width, args.height, "add schedule", deadline)
        checks.append(("form", form))

        time.sleep(0.2)
        # Tab ends the Enter transition guard and advances the field.
        os.write(master, b"\t")
        time.sleep(0.2)
        os.write(master, b"0 9 * * 1-5")
        time.sleep(0.2)
        os.write(master, b"\t")
        time.sleep(0.2)
        os.write(master, PROMPT.encode())
        time.sleep(0.2)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        label = wait_for(
            master,
            transcript,
            args.width,
            args.height,
            "sent by scheduled task",
            deadline,
        )
        checks.append(("picker", label))
        frame = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(frame + "\n")
        checks.append(("full prompt tail", "today" in frame))
        checks.append(("truncated preview absent", "release notes file today" in frame))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
    passed = all(ok for _, ok in checks)
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
