#!/usr/bin/env python3
"""Prove a TUI launch writes a bounded log and /status names it."""

from __future__ import annotations

import argparse
import json
import os
import pty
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


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-launch-log-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_dir = root / "claude"
    for path in (home, project, bin_dir, claude_dir):
        path.mkdir()
    (project / "README.md").write_text("launch log probe\n")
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

    evidence = Path(args.evidence_dir) / f"launch-log-{int(time.time())}"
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
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        deadline = time.time() + args.timeout
        ready = False
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if "Ask anything" in screen_text(transcript, args.width, args.height):
                ready = True
                break
        checks.append(("composer", ready))
        os.write(master, b"/status\r")
        expected = f"launch log: {home / 'logs' / 'baton.log'}"
        seen = False
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.2, transcript)
            if "launch log:" in screen_text(transcript, args.width, args.height):
                seen = True
                break
        frame = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(frame + "\n")
        checks.append(("status names the log", seen))
        checks.append(("status names the path", expected in frame))
        log = home / "logs" / "baton.log"
        checks.append(("log exists", log.is_file()))
        text = log.read_text() if log.is_file() else ""
        checks.append(("start line", text.startswith("start baton ")))
        checks.append(("pid line", f" pid {pid} " in text))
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
