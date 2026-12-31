#!/usr/bin/env python3
"""Prove Unicode Ctrl+letter keymap loading, capture, and matching in the TUI.

The user config binds the command palette to ctrl+в (Cyrillic ve), the letter a
Russian keyboard layout reports for that key. The probe sends Kitty CSI u
sequences for Ctrl+в and Ctrl+В, requires the palette to open and the default
ctrl+k to stop opening it, opens `/keymap`, captures Ctrl+ф for `expand_diffs`,
checks both bindings persist in config.json, and reuses Ctrl+в. No model turn is
spent and the real store is untouched.
"""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

# CSI 1074 ; 5 u: code point U+0432 (в) with the Ctrl modifier (1 + 4).
CTRL_CYRILLIC_VE = b"\x1b[1074;5u"
# U+0412 (В), U+0444 (ф), both with the Ctrl modifier.
CTRL_CYRILLIC_VE_UPPER = b"\x1b[1042;5u"
CTRL_CYRILLIC_EF = b"\x1b[1092;5u"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=130)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-unicode-keymap-"))
    home = root / "home"
    user_home = root / "user"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"unicode-keymap-{unique_suffix()}"
    for directory in (home, user_home, work, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (work / ".git").mkdir()
    config = home / "config.json"
    config.write_text(json.dumps({"keymap": {"command_palette": "ctrl+в"}}) + "\n")
    (evidence / "config-before.json").write_text(config.read_text())

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["HOME"] = str(user_home)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        for name in (
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_PLUGIN_DIRS",
            "XDG_CONFIG_HOME",
            "BATON_HEADFUL",
            "BATON_POLICY_FILE",
        ):
            env.pop(name, None)
        os.execvpe(str(binary), [str(binary)], env)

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

    def pump_until(predicate, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if predicate(read_screen()):
                return True
            time.sleep(0.002)
        return False

    def type_text(value: str) -> None:
        for character in value:
            os.write(master, character.encode())
            time.sleep(0.005)

    summary: dict[str, object] = {"provenance": binary_identity(binary), "checks": []}
    passed = False
    error = None
    try:
        if not pump_until(lambda text: "Ask anything" in text, args.timeout):
            raise RuntimeError("the TUI did not show the composer")

        os.write(master, CTRL_CYRILLIC_VE)
        if not pump_until(lambda text: "palette |" in text, args.timeout):
            raise RuntimeError("ctrl+в from the config did not open the command palette")
        (evidence / "screen-palette-lower.txt").write_text(read_screen() + "\n")
        summary["checks"].append("ctrl+в opened the palette")

        os.write(master, b"\x1b")
        if not pump_until(
            lambda text: "palette |" not in text and "Ask anything" in text, args.timeout
        ):
            raise RuntimeError("the palette did not close on escape")

        os.write(master, CTRL_CYRILLIC_VE_UPPER)
        if not pump_until(lambda text: "palette |" in text, args.timeout):
            raise RuntimeError("uppercase ctrl+В did not match ctrl+в")
        summary["checks"].append("ctrl+В uppercase matched ctrl+в")

        os.write(master, b"\x1b")
        if not pump_until(
            lambda text: "palette |" not in text and "Ask anything" in text, args.timeout
        ):
            raise RuntimeError("the palette did not close after the uppercase match")

        os.write(master, b"\x0b")
        deadline = time.time() + 1.0
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.02)
        if "palette |" in read_screen():
            raise RuntimeError("the replaced ctrl+k default still opened the palette")
        summary["checks"].append("ctrl+k no longer opens the palette")

        type_text("/keymap\r")
        if not pump_until(
            lambda text: "open the command palette  ctrl+в" in text, args.timeout
        ):
            raise RuntimeError("the keymap picker does not show the loaded ctrl+в binding")
        (evidence / "screen-keymap-before.txt").write_text(read_screen() + "\n")
        summary["checks"].append("picker shows the loaded ctrl+в binding")

        # The Enter that opened the picker arms the transition guard. A
        # down-up pair keeps the same row and clears the guard.
        os.write(master, b"\x1b[B")
        if not pump_until(lambda text: "Keymap: 2/8" in text, args.timeout):
            raise RuntimeError("Down did not move the keymap selection")
        os.write(master, b"\x1b[A")
        if not pump_until(lambda text: "Keymap: 1/8" in text, args.timeout):
            raise RuntimeError("Up did not return to the first keymap row")
        os.write(master, b"\r")
        if not pump_until(lambda text: "capturing" in text, args.timeout):
            raise RuntimeError("Enter did not start key capture")
        os.write(master, CTRL_CYRILLIC_EF)
        if not pump_until(
            lambda text: "expand_diffs bound to ctrl+ф" in text
            and "expand or collapse long diffs  ctrl+ф" in text,
            args.timeout,
        ):
            raise RuntimeError("capturing ctrl+ф did not rebind expand_diffs")
        (evidence / "screen-keymap-captured.txt").write_text(read_screen() + "\n")
        captured_config = json.loads(config.read_text())
        (evidence / "config-after.json").write_text(
            json.dumps(captured_config, indent=2) + "\n"
        )
        keymap = captured_config.get("keymap", {})
        if keymap.get("command_palette") != "ctrl+в":
            raise RuntimeError("capture dropped the existing command_palette binding")
        if keymap.get("expand_diffs") != "ctrl+ф":
            raise RuntimeError("capture did not persist expand_diffs as ctrl+ф")
        summary["checks"].append("capture saved both Unicode bindings")

        os.write(master, b"\x1b")
        if not pump_until(
            lambda text: "Keymap:" not in text and "Ask anything" in text, args.timeout
        ):
            raise RuntimeError("the composer did not return after the picker closed")

        os.write(master, CTRL_CYRILLIC_VE)
        if not pump_until(lambda text: "palette |" in text, args.timeout):
            raise RuntimeError("ctrl+в stopped opening the palette after capture")
        summary["checks"].append("ctrl+в still opens the palette after capture")

        os.write(master, b"\x1b")
        if not pump_until(
            lambda text: "palette |" not in text and "Ask anything" in text, args.timeout
        ):
            raise RuntimeError("the palette did not close before quit")
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary["error"] = error
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        (evidence / "screen.txt").write_text(read_screen() + "\n")
        exit_code = None
        try:
            if passed:
                os.write(master, b"/quit\r")
                pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        shutil.rmtree(root, ignore_errors=True)
        summary["exit_code"] = exit_code
        summary["passed"] = passed and exit_code == 0 and error is None
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "unicode-keymap-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
