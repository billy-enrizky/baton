#!/usr/bin/env python3
"""Prove `/skills ` completes a skill name, Tab fills it, and Enter opens the filtered picker."""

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

ALPHA = "zzprobe-alpha"
BETA = "zzprobe-beta"
ALPHA_ROW = f"filter the skills picker to {ALPHA}"
BETA_ROW = f"filter the skills picker to {BETA}"


def write_skill(root: Path, name: str, description: str | None, extra: str = "") -> None:
    directory = root / "skills" / name
    directory.mkdir(parents=True, exist_ok=True)
    lines = ["---", f"name: {name}"]
    if description is not None:
        lines.append(f"description: {description}")
    if extra:
        lines.append(extra)
    lines.append("---")
    (directory / "SKILL.md").write_text("\n".join(lines) + "\n")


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

    root = Path(tempfile.mkdtemp(prefix="baton-skills-completion-"))
    home = root / "home"
    user_home = root / "user"
    claude_config = root / "claude-config"
    repo = root / "repo"
    evidence = Path(args.evidence_dir) / f"skills-completion-{unique_suffix()}"
    for directory in (home, user_home, claude_config, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("skills completion probe\n")
    write_skill(claude_config, ALPHA, "Alpha probe skill")
    write_skill(claude_config, BETA, "Beta probe skill")
    write_skill(claude_config, "zzprobe-hidden", "Hidden probe skill", "user-invocable: false")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["HOME"] = str(user_home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_config)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        for name in ("CODEX_HOME", "CLAUDE_CODE_PLUGIN_DIRS", "XDG_CONFIG_HOME"):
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

    def type_text(text: str) -> None:
        for character in text:
            os.write(master, character.encode())
            time.sleep(0.005)

    summary: dict[str, object] = {"provenance": binary_identity(binary), "checks": []}
    passed = False
    error = None
    try:
        if not pump_until(lambda text: "Ask anything" in text, args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        type_text("/skills ")
        if not pump_until(lambda text: ALPHA_ROW in text, args.timeout):
            raise RuntimeError(f"the completion did not offer {ALPHA_ROW}")
        offered_screen = read_screen()
        (evidence / "offered-screen.txt").write_text(offered_screen + "\n")
        if "tab/enter complete" not in offered_screen:
            raise RuntimeError("the suggestion list did not offer the completion key")
        if "zzprobe-hidden" in offered_screen:
            raise RuntimeError("a user-invocable: false skill reached the completion list")
        summary["checks"].append("offered")

        type_text("zzprobe-a")
        if not pump_until(
            lambda text: ALPHA_ROW in text and BETA_ROW not in text, args.timeout
        ):
            raise RuntimeError("the typed prefix did not narrow the completion to the alpha skill")
        (evidence / "filtered-screen.txt").write_text(read_screen() + "\n")
        summary["checks"].append("prefix filtered")

        os.write(master, b"\t")
        if not pump_until(
            lambda text: f"/skills {ALPHA}" in text and "enter runs it" in text, args.timeout
        ):
            raise RuntimeError("tab did not put the skill name in the composer")
        (evidence / "completed-screen.txt").write_text(read_screen() + "\n")
        summary["checks"].append("tab completed")

        os.write(master, b"\r")
        if not pump_until(
            lambda text: "Skills: 1" in text and f"filter: {ALPHA}" in text, args.timeout
        ):
            raise RuntimeError("enter on the completed line did not open the filtered picker")
        picker_screen = read_screen()
        (evidence / "picker-screen.txt").write_text(picker_screen + "\n")
        if ALPHA not in picker_screen or BETA in picker_screen:
            raise RuntimeError("the picker did not show exactly the completed skill")
        summary["checks"].append("enter opened the filtered picker")
        summary["offered"] = ALPHA_ROW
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
        (Path(args.evidence_dir) / "skills-completion-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
