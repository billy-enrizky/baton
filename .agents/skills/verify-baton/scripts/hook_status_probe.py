#!/usr/bin/env python3
"""Prove a long turn.before hook shows its status and elapsed time in the TUI."""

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
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)
for _line in sys.stdin:
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "HOOK_DONE",
        "session_id": "hook-status",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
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
    root = Path(tempfile.mkdtemp(prefix="baton-hook-status-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_dir = root / "claude"
    for path in (home, project, bin_dir, claude_dir):
        path.mkdir()
    (project / "README.md").write_text("hook status probe\n")
    (project / "baton.json").write_text(
        json.dumps({"turn": {"before": ["sleep 6; date +%s > hook-ran.txt"]}}) + "\n"
    )
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)
    subprocess.run(["git", "add", "README.md", "baton.json"], cwd=project, check=True)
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
    trust_env = os.environ.copy()
    trust_env["BATON_HOME"] = str(home)
    subprocess.run(
        [str(binary), "project", "trust", str(project)],
        env=trust_env,
        check=True,
        capture_output=True,
        text=True,
    )
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"hook-status-{int(time.time())}"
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
                "--yolo",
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
    frames: list[str] = []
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
        os.write(master, b"hi\r")
        for index in range(24):
            pump(master, 0.5, transcript)
            frame = screen_text(transcript, args.width, args.height)
            frames.append(frame)
            (evidence / f"frame-{index:02d}.txt").write_text(frame + "\n")
            if "HOOK_DONE" in frame:
                break
        seen = "\n".join(frames)
        checks.append(
            ("start notice", "running turn.before (1 command)" in seen)
        )
        checks.append(
            ("heartbeat", "turn.before still running after 5s" in seen)
        )
        checks.append(("reply after hook", "HOOK_DONE" in seen))
        checks.append(("hook ran", (project / "hook-ran.txt").is_file()))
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
