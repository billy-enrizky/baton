#!/usr/bin/env python3
"""Prove /memory shows and enforces a managed auto-memory lock."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size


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


def select_row(master, transcript, width, height, label, tries=30):
    os.write(master, b"\x1b[H")
    pump(master, 0.1, transcript)
    for _ in range(tries):
        text = screen_text(transcript, width, height)
        if any(f"❯ {label}" in line for line in text.splitlines()):
            return True
        os.write(master, b"\x1b[B")
        pump(master, 0.08, transcript)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-memory-policy-"))
    home = root / "home"
    claude = root / "claude"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    policy = root / "policy.json"
    policy.write_text(json.dumps({
        "schemaVersion": 1,
        "organization": "Example Corp",
        "settings": {"autoMemory": {"value": False, "locked": True}},
        "limits": {},
    }))

    evidence = Path(args.evidence_dir) / f"memory-policy-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_POLICY_FILE"] = str(policy)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["CODEX_HOME"] = str(root / "codex-empty")
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        for ch in "/memory":
            os.write(master, ch.encode())
            pump(master, 0.02, transcript)
        os.write(master, b"\r")
        checks.append(("picker opened", wait_for_screen(master, "Memory |", args.timeout, transcript, args.width, args.height)))
        wait_for_screen(master, "Auto-memory", args.timeout, transcript, args.width, args.height)
        picker = screen_text(transcript, args.width, args.height)
        checks.append(("locked detail", "locked by" in picker))
        selected = select_row(master, transcript, args.width, args.height, "Auto-memory")
        checks.append(("auto-memory row selected", selected))
        pump(master, 0.3, transcript)
        checks.append(("read-only hint", "auto-memory read-only" in screen_text(transcript, args.width, args.height)))
        os.write(master, b"\x1b[C")
        checks.append(("toggle refused", wait_for_screen(master, "auto-memory is read-only", args.timeout, transcript, args.width, args.height)))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "memory-policy-probe-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
