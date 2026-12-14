#!/usr/bin/env python3
"""Prove keyboard transcript selection copies one line and an anchored range."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size, wait_for  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

reply = "alpha line\nbeta line\ngamma line"
for _line in sys.stdin:
    print(json.dumps({
        "type": "stream_event",
        "session_id": "transcript-select-probe",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "transcript-select-probe",
        "usage": {"input_tokens": 1, "output_tokens": 3},
    }), flush=True)
    break
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-transcript-select-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("transcript select probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
    project = project.resolve()
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
        VISUAL="/bin/true",
        EDITOR="/bin/true",
        BATON_CLIPBOARD_COMMAND="cat",
    )
    seeded = subprocess.run(
        [
            str(binary),
            "exec",
            "-p",
            "claude",
            "-C",
            str(project),
            "seed the transcript",
            "--json",
        ],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if seeded.returncode != 0:
        print(seeded.stderr, file=sys.stderr)
        return 1
    accepted = json.loads(seeded.stdout)
    thread_id = accepted["thread_id"]

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "-C", str(project), "-t", thread_id],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 1.0, transcript)
        os.write(master, b"\x1b[18~")
        checks["select mode"] = wait_screen(
            master, "transcript select", 5, transcript, args.width, args.height
        )
        os.write(master, b"y")
        checks["line copy"] = wait_screen(
            master,
            "1 transcript line",
            5,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"\x1b[18~")
        checks["select reopened"] = wait_screen(
            master, "transcript select", 5, transcript, args.width, args.height
        )
        os.write(master, b"\x1b[H")
        pump(master, 0.2, transcript)
        os.write(master, b"v")
        pump(master, 0.2, transcript)
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"Y")
        checks["range copy"] = wait_screen(
            master,
            "2 transcript lines",
            5,
            transcript,
            args.width,
            args.height,
        )
    finally:
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        reap(pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"transcript-select-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "checks": checks,
            "binary": binary_identity(binary),
            "passed": all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "transcript-select-latest.path").write_text(
            str(evidence)
        )
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
