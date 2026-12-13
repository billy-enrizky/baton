#!/usr/bin/env python3
"""Prove /memory uses a trusted project .codex/config.toml fallback list."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.05, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-codex-memory-"))
    home, workdir, codex, claude = root / "home", root / "project", root / "codex", root / "claude"
    for path in (home, workdir, codex, claude, workdir / ".codex"):
        path.mkdir(parents=True)
    project = workdir.resolve()
    (codex / "config.toml").write_text(
        'project_doc_fallback_filenames = ["TEAM.md"]\n'
        f'[projects."{project}"]\ntrust_level = "trusted"\n'
    )
    (workdir / ".codex" / "config.toml").write_text(
        'project_doc_fallback_filenames = ["PROJECT.md"]\n'
    )
    (workdir / "PROJECT.md").write_text("project memory\n")
    (workdir / "TEAM.md").write_text("user fallback\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CODEX_HOME"] = str(codex)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"codex-project-memory-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/memory\r")
        checks["picker"] = wait_for(
            master, "Memory |", args.timeout, transcript, args.width, args.height
        )
        checks["project fallback"] = wait_for(
            master, "PROJECT.md", args.timeout, transcript, args.width, args.height
        )
        checks["codex marker"] = wait_for(
            master, "Codex fallback", args.timeout, transcript, args.width, args.height
        )
        rendered = screen_text(transcript, args.width, args.height)
        checks["user fallback replaced"] = "TEAM.md" not in rendered
        (evidence / "screen.txt").write_text(rendered + "\n")
        summary = {
            "checks": checks,
            "passed": all(checks.values()),
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if summary["passed"] else 1
    finally:
        try:
            os.write(master, b"\x1b")
            pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
