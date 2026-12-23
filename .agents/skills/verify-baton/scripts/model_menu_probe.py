#!/usr/bin/env python3
"""Prove `/model` opens a harness picker and then that harness's model list."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from auto_delegate_probe import FAKE_CODEX  # noqa: E402
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

PROVIDERS = ("codex", "claude", "cursor", "grok", "opencode", "antigravity")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--max-menu-ms", type=int, default=1000)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-model-menu-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"model-menu-probe-{unique_suffix()}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    for name in ("codex", "claude", "cursor-agent", "grok", "opencode", "antigravity"):
        wrapper = fake_bin / name
        wrapper.write_text(
            "#!/bin/sh\n"
            f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
        )
        wrapper.chmod(0o755)
    (repo / "README.md").write_text("model menu probe\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "-C", str(repo)],
            os.environ,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                return True
            time.sleep(0.002)
        return False

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        for character in "/model":
            os.write(master, character.encode())
            time.sleep(0.002)
        sent = time.time()
        os.write(master, b"\r")
        if not wait_for("Model: choose a harness", args.max_menu_ms / 1000):
            raise RuntimeError("/model did not open the harness picker")
        # The picker and the slash suggestions are separate widgets. Wait for
        # the settled frame: every harness row drawn and the suggestion hint
        # gone, so a transient frame cannot hide a row behind the other widget.
        deadline = time.time() + args.max_menu_ms / 1000
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            settled = read_screen()
            if (
                all(label in settled for label in PROVIDERS)
                and "tab/enter complete" not in settled
            ):
                break
            time.sleep(0.005)
        menu_ms = int((time.time() - sent) * 1000)
        menu_screen = read_screen()
        missing = [label for label in PROVIDERS if label not in menu_screen]
        (evidence / "harness-picker.txt").write_text(menu_screen + "\n")
        if missing:
            raise RuntimeError(f"the harness picker is missing: {', '.join(missing)}")
        if "tab/enter complete" in menu_screen:
            raise RuntimeError("the slash suggestions still cover the harness picker")
        # The picker starts on the thread's current harness (claude here).
        if not any(
            "❯" in line and "claude" in line for line in read_screen().splitlines()
        ):
            raise RuntimeError("the picker did not start on the current harness")
        # This PTY reports presses only, so the Enter that opened the picker
        # arms the transition guard until another key or the window expires.
        # A navigation key ends the guard, as it does for a user.
        os.write(master, b"\x1b[B")
        pump = time.time() + 0.3
        while time.time() < pump:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.01)
        os.write(master, b"\x1b[A")
        deadline = time.time() + 2.0
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if any(
                "❯" in line and "claude" in line
                for line in read_screen().splitlines()
            ):
                break
            time.sleep(0.01)
        if not any(
            "❯" in line and "claude" in line for line in read_screen().splitlines()
        ):
            raise RuntimeError("the claude harness row could not be selected")
        submenu_sent = time.time()
        os.write(master, b"\r")
        if not wait_for("claude models |", args.timeout):
            raise RuntimeError("the claude model list did not open")
        submenu_ms = int((time.time() - submenu_sent) * 1000)
        (evidence / "claude-models.txt").write_text(read_screen() + "\n")
        summary = {
            "binary_sha256": binary_identity(binary),
            "menu_ms": menu_ms,
            "submenu_ms": submenu_ms,
            "providers_seen": list(PROVIDERS),
            "missing": missing,
            "max_menu_ms": args.max_menu_ms,
            "screens": ["harness-picker.txt", "claude-models.txt"],
        }
        passed = menu_ms <= args.max_menu_ms and not missing
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "model-menu-probe-latest.path").write_text(
            str(evidence)
        )
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
