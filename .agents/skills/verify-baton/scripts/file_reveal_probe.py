#!/usr/bin/env python3
"""Prove the file preview reveals its file in the system file manager."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FAKE_CODEX = r'''#!/usr/bin/env python3
import sys

if "--version" in sys.argv:
    print("codex 0.0.0")
sys.exit(0)
'''

FAKE_REVEAL = r'''#!/bin/sh
printf '%s\n' "$@" >> "$BATON_REVEAL_LOG"
exit 0
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--width", type=int, default=110)
    parser.add_argument("--height", type=int, default=32)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-file-reveal-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    codex_home = root / "codex"
    for path in (home, workdir, bin_dir, codex_home):
        path.mkdir()
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(codex.stat().st_mode | stat.S_IXUSR)
    reveal_name = "open" if sys.platform == "darwin" else "xdg-open"
    reveal = bin_dir / reveal_name
    reveal.write_text(FAKE_REVEAL)
    reveal.chmod(reveal.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("# reveal probe\n")
    log = root / "reveal.log"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CODEX_HOME"] = str(codex_home)
        env["BATON_REVEAL_LOG"] = str(log)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-m", "gpt-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()

    def screen_text() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if needle in screen_text():
                return True
        return False

    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for_screen("Ask anything", args.timeout)
        os.write(master, b"/preview README.md\r")
        checks["preview open"] = wait_for_screen("file preview", args.timeout)
        checks["reveal hint"] = wait_for_screen("f reveal", args.timeout)
        os.write(master, b"f")
        checks["reveal notice"] = wait_for_screen("revealed", args.timeout)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    logged = log.read_text() if log.exists() else ""
    checks["system command named the file"] = "README.md" in logged
    if sys.platform == "darwin":
        checks["finder reveal flag"] = "-R" in logged.split()
    evidence = Path(args.evidence_dir) / (
        f"file-reveal-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text())
    (evidence / "reveal.log").write_text(logged)
    summary = {
        "label": args.label,
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
