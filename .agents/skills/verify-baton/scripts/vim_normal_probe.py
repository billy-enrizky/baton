#!/usr/bin/env python3
"""Prove Vim composer mode in the real TUI: startup normal, insert and escape,
normal-mode edits and counts, undo, Enter from normal, the keymap toggle, and
the `/settings` row writing `vimMode`."""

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
    read_available,
    reap,
    set_size,
    unique_suffix,
)

ESC = b"\x1b"
ENTER = b"\r"
DOWN = b"\x1b[B"
LEFT = b"\x1b[D"
CTRL_X = b"\x18"


def mode_title(text: str, label: str) -> bool:
    return any(f" {label} " in line for line in text.splitlines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-vim-normal-"))
    home = root / "home"
    user_home = root / "user"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"vim-normal-{unique_suffix()}"
    for directory in (home, user_home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("vim normal mode probe\n")
    config_path = home / "config.json"
    config_path.write_text(
        json.dumps(
            {"vimMode": True, "keymap": {"toggle_vim_mode": "ctrl+x"}},
            indent=2,
        )
        + "\n"
    )

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["HOME"] = str(user_home)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        for name in ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "CLAUDE_CODE_DISABLE_AUTO_MEMORY"):
            env.pop(name, None)
        os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], env)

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

    def send(keys: bytes, delay: float = 0.02) -> None:
        os.write(master, keys)
        time.sleep(delay)

    def type_text(text: str) -> None:
        for character in text:
            send(character.encode(), 0.01)

    summary: dict[str, object] = {"provenance": binary_identity(binary)}
    passed = False
    error = None
    try:
        if not pump_until(lambda text: "Ask anything" in text, args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        if not pump_until(lambda text: mode_title(text, "NORMAL"), args.timeout):
            raise RuntimeError("vimMode on did not start the composer in normal mode")
        (evidence / "01-startup-normal.txt").write_text(read_screen() + "\n")
        if mode_title(read_screen(), "INSERT"):
            raise RuntimeError("normal mode must not show the insert title")

        type_text("zqz")
        time.sleep(0.2)
        text = read_screen()
        if "zqz" in text:
            raise RuntimeError("normal mode inserted plain characters")
        if not mode_title(text, "NORMAL"):
            raise RuntimeError("normal mode left normal after swallowed typing")

        send(b"i")
        if not pump_until(lambda text: mode_title(text, "INSERT"), args.timeout):
            raise RuntimeError("i did not enter insert mode")
        type_text("hello world")
        if not pump_until(lambda text: "hello world" in text, args.timeout):
            raise RuntimeError("insert mode did not type the draft")

        send(ESC)
        if not pump_until(
            lambda text: mode_title(text, "NORMAL") and "hello world" in text,
            args.timeout,
        ):
            raise RuntimeError("escape did not return to normal mode and keep the draft")
        (evidence / "02-normal-draft.txt").write_text(read_screen() + "\n")

        type_text("0~")
        if not pump_until(lambda text: "Hello world" in text, args.timeout):
            raise RuntimeError("0 then ~ did not toggle the first character")
        type_text("3l~")
        if not pump_until(lambda text: "HelLo world" in text, args.timeout):
            raise RuntimeError("3l then ~ did not toggle the fourth character")
        type_text("x")
        if not pump_until(
            lambda text: "Helo world" in text and "HelLo world" not in text,
            args.timeout,
        ):
            raise RuntimeError("x did not delete the character under the cursor")
        type_text("u")
        if not pump_until(lambda text: "HelLo world" in text, args.timeout):
            raise RuntimeError("u did not restore the deleted character")
        type_text("2~")
        if not pump_until(lambda text: "HellO world" in text, args.timeout):
            raise RuntimeError("2~ did not toggle two characters")
        (evidence / "03-normal-edits.txt").write_text(read_screen() + "\n")

        send(ESC)
        if not pump_until(lambda text: "composer cleared" in text, args.timeout):
            raise RuntimeError("escape in normal mode did not clear the composer")
        text = read_screen()
        if "HellO world" in text:
            raise RuntimeError("the draft survived the normal-mode escape")
        if not mode_title(text, "NORMAL"):
            raise RuntimeError("clearing from normal mode left normal mode")

        send(b"i")
        if not pump_until(lambda text: mode_title(text, "INSERT"), args.timeout):
            raise RuntimeError("i after clearing did not enter insert mode")
        type_text("/status")
        send(ESC)
        if not pump_until(lambda text: mode_title(text, "NORMAL"), args.timeout):
            raise RuntimeError("escape did not enter normal mode on the slash command")
        send(ENTER)
        if not pump_until(lambda text: "thread:" in text, args.timeout):
            raise RuntimeError("enter from normal mode did not run /status")
        if not pump_until(lambda text: mode_title(text, "INSERT"), args.timeout):
            raise RuntimeError("running a command from normal mode did not return to insert")
        (evidence / "04-enter-from-normal.txt").write_text(read_screen() + "\n")

        send(CTRL_X)
        if not pump_until(lambda text: "vim composer mode off" in text, args.timeout):
            raise RuntimeError("the keymap toggle did not turn vim mode off")
        text = read_screen()
        if mode_title(text, "NORMAL") or mode_title(text, "INSERT"):
            raise RuntimeError("turning vim mode off left a mode title behind")
        send(CTRL_X)
        if not pump_until(
            lambda text: "vim composer mode on; esc enters normal, i or a inserts" in text,
            args.timeout,
        ):
            raise RuntimeError("the keymap toggle did not turn vim mode back on")
        if not pump_until(lambda text: mode_title(text, "NORMAL"), args.timeout):
            raise RuntimeError("turning vim mode on did not start in normal mode")
        (evidence / "05-keymap-toggle.txt").write_text(read_screen() + "\n")

        send(b"i")
        if not pump_until(lambda text: mode_title(text, "INSERT"), args.timeout):
            raise RuntimeError("i did not enter insert mode before /settings")
        type_text("/settings")
        send(ENTER)
        if not pump_until(lambda text: "Settings: global and" in text, args.timeout):
            raise RuntimeError("/settings did not open the settings picker")
        for _ in range(5):
            send(DOWN)
        if not pump_until(
            lambda text: any(
                "❯" in line and "vim composer mode: on" in line for line in text.splitlines()
            ),
            args.timeout,
        ):
            raise RuntimeError("the settings picker did not select the vim composer mode row")
        send(LEFT)
        send(ENTER)
        if not pump_until(
            lambda text: "vim composer mode off; the composer types directly" in text,
            args.timeout,
        ):
            raise RuntimeError("the settings row did not turn vim mode off")
        (evidence / "06-settings-row.txt").write_text(read_screen() + "\n")
        send(ESC)
        time.sleep(0.3)
        saved = json.loads(config_path.read_text())
        if saved.get("vimMode") is not False:
            raise RuntimeError(f"the settings row did not write vimMode false: {saved}")
        summary["saved_vim_mode"] = saved.get("vimMode")
        summary["stages"] = [
            "startup-normal",
            "normal-draft",
            "normal-edits",
            "enter-from-normal",
            "keymap-toggle",
            "settings-row",
        ]
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary["error"] = error
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        (evidence / "screen.txt").write_text(read_screen() + "\n")
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        time.sleep(0.2)
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "vim-normal-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
