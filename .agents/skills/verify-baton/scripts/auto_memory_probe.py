#!/usr/bin/env python3
"""Prove the Auto-memory toggle writes Claude and Codex settings.

The probe starts the real TUI with isolated Claude and Codex config homes,
opens /memory, toggles Auto-memory off, and checks both files keep unrelated
keys while gaining the disabled settings. It spends no model tokens.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.02)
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
    root = Path(tempfile.mkdtemp(prefix="baton-auto-memory-"))
    home, repo, claude, codex = (
        root / "home",
        root / "repo",
        root / "claude",
        root / "codex",
    )
    for directory in (home, repo, claude, codex):
        directory.mkdir()
    (claude / "settings.json").write_text('{"theme":"dark"}\n')
    (codex / "config.toml").write_text('model = "x"\n[memories]\nversion = "v2"\n')

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["CODEX_HOME"] = str(codex)
        env["EDITOR"] = "true"
        env["VISUAL"] = "true"
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"auto-memory-probe-{int(time.time())}"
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
        for _ in range(5):
            os.write(master, b"\x1b[B")
            probe.pump(master, 0.05, transcript)
        selected = next(
            (
                line
                for line in screen_text(transcript, args.width, args.height).splitlines()
                if "❯" in line
            ),
            "",
        )
        checks["auto-memory selected"] = "Auto-memory" in selected and "index" not in selected
        os.write(master, b"\r")
        checks["toggle notice"] = wait_for(
            master,
            "auto-memory user setting off",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        claude_value = json.loads((claude / "settings.json").read_text())
        checks["claude disabled"] = claude_value.get("autoMemoryEnabled") is False
        checks["claude preserved"] = claude_value.get("theme") == "dark"
        codex_text = (codex / "config.toml").read_text()
        checks["codex disabled"] = (
            "generate_memories = false" in codex_text
            and "use_memories = false" in codex_text
        )
        checks["codex preserved"] = (
            'model = "x"' in codex_text and 'version = "v2"' in codex_text
        )
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {"checks": checks, "passed": passed, "evidence": str(evidence)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if passed else 1
    finally:
        try:
            os.write(master, b"/quit\r")
            probe.pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            probe.reap(pid, 5)
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
