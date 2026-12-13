#!/usr/bin/env python3
"""Prove the roles picker opens the prompt and hooks files from a real TUI."""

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


def type_keys(master, keys: str, transcript) -> None:
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.03, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-roles-picker-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    (workdir / "README.md").write_text("roles picker probe\n")
    editor = root / "editor"
    editor.write_text("#!/bin/sh\nprintf '%s' \"$1\" > \"$BATON_PROBE_EDITOR_MARKER\"\nexit 0\n")
    editor.chmod(0o755)
    editor_marker = root / "editor-marker"

    evidence = Path(args.evidence_dir) / f"roles-picker-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = str(editor)
        env["BATON_PROBE_EDITOR_MARKER"] = str(editor_marker)
        env.pop("EDITOR", None)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/roles", transcript)
        os.write(master, b"\r")
        checks.append(("picker opens", wait_for_screen(master, "roles (4)", args.timeout, transcript, args.width, args.height)))
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("prompt action named", "e edit prompt" in screen))
        checks.append(("hooks action named", "h edit hooks" in screen))
        (evidence / "picker-screen.txt").write_text(screen)

        os.write(master, b"e")
        deadline = time.time() + args.timeout
        prompt = home / "roles" / "orchestrator.md"
        while time.time() < deadline and not prompt.is_file():
            pump(master, 0.1, transcript)
        checks.append(("prompt file created", prompt.is_file()))
        prompt_text = prompt.read_text() if prompt.is_file() else ""
        checks.append(("prompt file has the default prompt", len(prompt_text.strip()) > 0))
        deadline = time.time() + args.timeout
        while time.time() < deadline and not editor_marker.is_file():
            pump(master, 0.1, transcript)
        checks.append(("editor opened the prompt", editor_marker.is_file()))
        checks.append(
            (
                "editor received the prompt path",
                editor_marker.is_file() and editor_marker.read_text() == str(prompt),
            )
        )
        editor_marker.unlink(missing_ok=True)

        type_keys(master, "/roles", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "picker reopens",
                wait_for_screen(master, "roles (4)", args.timeout, transcript, args.width, args.height),
            )
        )
        os.write(master, b"h")
        config = home / "roles.json"
        deadline = time.time() + args.timeout
        while time.time() < deadline and not config.is_file():
            pump(master, 0.1, transcript)
        checks.append(("hooks file created", config.is_file()))
        config_text = config.read_text() if config.is_file() else ""
        checks.append(("hooks file names hooks", '"hooks"' in config_text))
        checks.append(
            (
                "hooks file is private",
                (config.stat().st_mode & 0o777) == 0o600 if config.is_file() else False,
            )
        )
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
    latest = Path(args.evidence_dir) / "roles-picker-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
