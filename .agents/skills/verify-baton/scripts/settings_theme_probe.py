#!/usr/bin/env python3
"""Prove the /settings theme row repaints the palette and survives a restart.

The terminal never answers the OSC 11 query, so `auto` means dark. The probe
selects `light` in /settings, checks that the repaint uses the light text
color, restarts against the same home to check the choice persisted, and then
selects `auto` again to check the terminal background wins once more.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

DARK_TEXT = b"38;2;229;231;235"
LIGHT_TEXT = b"38;2;31;41;55"
DOWN = b"\x1b[B"
UP = b"\x1b[A"
RIGHT = b"\x1b[C"


def launch(binary: Path, home: Path, cwd: Path):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, 100, 30)
    return pid, master


def wait_ready(master, transcript: bytearray, timeout: float) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if b"Ask anything" in transcript:
            return True
        time.sleep(0.01)
    return False


def wait_bytes(master, transcript: bytearray, needle: bytes, timeout: float) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
            if needle in data:
                return True
        time.sleep(0.01)
    return False


def choose_theme(master, transcript: bytearray, steps: int) -> tuple[bool, bytes]:
    marker = len(transcript)
    os.write(master, b"/settings")
    time.sleep(0.2)
    probe.pump(master, 0.2, transcript)
    os.write(master, b"\r")
    time.sleep(0.3)
    probe.pump(master, 0.3, transcript)
    for _ in range(3):
        os.write(master, DOWN)
        time.sleep(0.05)
    # Down/Up clears the press-only transition guard. It also resets the row's
    # value index to the stored choice, so it must come before the value keys.
    os.write(master, DOWN)
    time.sleep(0.05)
    os.write(master, UP)
    time.sleep(0.05)
    for _ in range(steps):
        os.write(master, RIGHT)
        time.sleep(0.05)
    marker = len(transcript)
    os.write(master, b"\r")
    time.sleep(0.5)
    probe.pump(master, 0.5, transcript)
    os.write(master, b"\x1b")
    time.sleep(0.1)
    return (len(transcript) > marker, bytes(transcript[marker:]))


def quit_tui(pid: int, master: int) -> None:
    try:
        os.write(master, b"/quit\r")
    except OSError:
        pass
    time.sleep(0.2)
    try:
        os.close(master)
    except OSError:
        pass
    deadline = time.time() + 5
    while time.time() < deadline:
        done, _ = os.waitpid(pid, os.WNOHANG)
        if done:
            return
        time.sleep(0.05)
    try:
        os.kill(pid, 9)
    except ProcessLookupError:
        pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-settings-theme-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence = Path(args.evidence_dir) / f"settings-theme-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    checks = []
    runs = {}

    # Run 1: auto is dark, choose light, repaint must be light only.
    pid, master = launch(binary, home, cwd)
    transcript = bytearray()
    ready = wait_ready(master, transcript, 10)
    first = bytes(transcript)
    (evidence / "auto.raw").write_bytes(first)
    checks.append({"name": "auto_paints_dark_first", "pass": ready and DARK_TEXT in first})
    changed, fresh = choose_theme(master, transcript, 1)
    (evidence / "light-change.raw").write_bytes(fresh)
    checks.append(
        {
            "name": "theme_row_names_the_detected_background",
            "pass": b"terminal background: dark" in bytes(transcript),
        }
    )
    checks.append(
        {
            "name": "choosing_light_repaints_light",
            "pass": changed and LIGHT_TEXT in fresh and DARK_TEXT not in fresh,
        }
    )
    quit_tui(pid, master)
    runs["light_change_bytes"] = len(fresh)

    # Run 2: the choice persisted; a silent terminal still paints light.
    pid, master = launch(binary, home, cwd)
    transcript = bytearray()
    ready = wait_ready(master, transcript, 10)
    persisted = bytes(transcript)
    (evidence / "persisted.raw").write_bytes(persisted)
    checks.append(
        {
            "name": "light_persists_across_restart",
            "pass": ready and LIGHT_TEXT in persisted and DARK_TEXT not in persisted,
        }
    )

    # Run 3 on the same session: choose auto again; the silent terminal wins.
    changed, fresh = choose_theme(master, transcript, 2)
    (evidence / "auto-change.raw").write_bytes(fresh)
    checks.append(
        {
            "name": "choosing_auto_returns_to_dark",
            "pass": changed and DARK_TEXT in fresh and LIGHT_TEXT not in fresh,
        }
    )
    quit_tui(pid, master)

    failed = [check for check in checks if not check["pass"]]
    summary = {
        "binary": str(binary),
        "binary_identity": probe.binary_identity(binary),
        "checks": checks,
        "runs": runs,
        "passed": not failed,
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
