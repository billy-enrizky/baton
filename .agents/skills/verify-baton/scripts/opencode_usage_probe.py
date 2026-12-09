#!/usr/bin/env python3
"""Prove /limits reads local OpenCode token and cost totals."""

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

STATS = """┌────────────────────────────────────────────────────────┐
│                       OVERVIEW                         │
├────────────────────────────────────────────────────────┤
│Sessions                                             20 │
│Messages                                              4 │
│Days                                                 13 │
└────────────────────────────────────────────────────────┘

┌────────────────────────────────────────────────────────┐
│                    COST & TOKENS                       │
├────────────────────────────────────────────────────────┤
│Total Cost                                        $0.00 │
│Avg Cost/Day                                      $0.00 │
│Avg Tokens/Session                                 3.7K │
│Median Tokens/Session                                 0 │
│Input                                             71.6K │
│Output                                               23 │
│Cache Read                                         1.8K │
│Cache Write                                           0 │
└────────────────────────────────────────────────────────┘
"""

FAKE = r'''#!/bin/sh
printf '%s\n' "$@" >> "$BATON_OPENCODE_ARGS"
case "$1" in
  --version)
    printf '%s\n' "0.0.0"
    ;;
  stats)
    cat <<'EOF'
__STATS__EOF
    ;;
esac
exit 0
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def type_keys(master, keys, transcript):
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.02, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-opencode-usage-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    args_log = root / "opencode-args"
    fake = bin_dir / "opencode"
    fake.write_text(FAKE.replace("__STATS__", STATS))
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"opencode-usage-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_OPENCODE_ARGS"] = str(args_log)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--yolo",
                "--mode",
                "single",
                "-p",
                "opencode",
                "-m",
                "test/model",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/limits", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "local totals visible",
                wait_for_screen(
                    master,
                    "local totals | 20 sessions | 4 messages | 13 days",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        checks.append(("local plan label", "opencode | local stats" in screen))
        checks.append(
            (
                "token totals",
                "tokens | input 71.6k | output 23 | cache read 1.8k | cache write 0"
                in screen,
            )
        )
        checks.append(("cost total", "cost | $0.00" in screen))
        checks.append(("snapshot age", "reported just now" in screen))
        checks.append(("stats command ran", args_log.is_file() and "stats" in args_log.read_text()))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "opencode-usage-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
