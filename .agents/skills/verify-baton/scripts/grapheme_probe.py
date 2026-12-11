#!/usr/bin/env python3
"""Prove a truncated tab title never splits an emoji cluster."""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import Screen, binary_identity, pump, read_available, reap, set_size  # noqa: E402

FAMILY = "\U0001F468\u200D\U0001F469\u200D\U0001F467\u200D\U0001F466"
TITLE = f"abcdefghijklmno{FAMILY}xyz"


def wait_for(master: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-grapheme-"))
    home = root / "home"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"grapheme-probe-{int(time.time())}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    passed = False
    error = None
    summary: dict[str, object] = {}
    try:
        if not wait_for(master, "Ask anything", args.timeout, args.width, args.height, transcript):
            raise RuntimeError("TUI did not show the composer")
        os.write(master, f"/rename {TITLE}\r".encode())
        if not wait_for(master, "renamed to", args.timeout, args.width, args.height, transcript):
            raise RuntimeError("rename did not apply")
        os.write(master, b"/new\r")
        if not wait_for(master, "2:", args.timeout, args.width, args.height, transcript):
            raise RuntimeError("the tab strip did not show two tabs")
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen.txt").write_text(text + "\n")
        tab_line = next((line for line in screen.lines() if "1:" in line), "")
        summary = {
            "binary": binary_identity(binary),
            "tab_line": tab_line,
            "expected": "1:abcdefghijklmno…",
            "split_cluster": "\u200d" in tab_line,
            "replacement_glyph": "\ufffd" in tab_line,
        }
        passed = (
            summary["expected"] in tab_line
            and not summary["split_cluster"]
            and not summary["replacement_glyph"]
        )
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        try:
            os.close(master)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)

    summary["error"] = error
    summary["passed"] = passed
    summary["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
