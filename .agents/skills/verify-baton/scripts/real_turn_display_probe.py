#!/usr/bin/env python3
"""Dogfood one real provider turn in the TUI and time what the screen shows."""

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
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

# The marker must not appear in the prompt. Otherwise the echoed user row
# satisfies the wait and the probe reports the echo time as the reply time.
PROMPT = "Reply with only the answer to nineteen plus twenty-three, as digits."


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--prompt", default=PROMPT)
    parser.add_argument("--expect", default="42")
    parser.add_argument("--expect-tool", default=None)
    parser.add_argument("--first-text", default="42")
    parser.add_argument("--provider", default=None)
    parser.add_argument("--model", default=None)
    parser.add_argument(
        "--permission",
        choices=("yolo", "full-auto", "plan", "none"),
        default="yolo",
        help="permission flags for the launched TUI",
    )
    parser.add_argument("--mode", choices=("single", "orchestrate"), default="single")
    parser.add_argument(
        "--home-seed",
        default=None,
        help="copy this directory's contents into the isolated BATON_HOME",
    )
    parser.add_argument(
        "--settle-ms",
        type=int,
        default=0,
        help="wait after the composer appears before typing, to let a warm finish",
    )
    parser.add_argument("--max-echo-ms", type=int, default=250)
    parser.add_argument("--max-spinner-ms", type=int, default=300)
    parser.add_argument("--max-first-text-ms", type=int, default=1000)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    home = tempfile.mkdtemp(prefix="baton-dogfood-home-")
    if args.home_seed:
        seed = Path(args.home_seed)
        for entry in seed.iterdir():
            target = Path(home) / entry.name
            if entry.is_dir():
                shutil.copytree(entry, target)
            else:
                shutil.copy2(entry, target)
    workdir = Path("/Users/billy/Documents/baton")

    evidence = Path(args.evidence_dir) / f"dogfood-turn-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = home
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        extra = []
        if args.provider:
            extra += ["-p", args.provider]
        if args.model:
            extra += ["-m", args.model]
        permission = {
            "yolo": ["--yolo"],
            "full-auto": ["--full-auto"],
            "plan": ["--plan"],
            "none": [],
        }[args.permission]
        os.execvpe(
            str(binary),
            [str(binary), *permission, "--mode", args.mode, *extra],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    marks: dict[str, float | bool] = {}

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                marks[key] = time.time()
                return True
        return False

    try:
        assert wait_for("Ask anything", 20, "composer"), "composer missing"
        if args.settle_ms > 0:
            time.sleep(args.settle_ms / 1000)
        for ch in args.prompt:
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        sent = time.time()
        os.write(master, b"\r")
        marks["sent"] = sent
        echo_needle = " ".join(args.prompt.split()[:3])
        echoed = wait_for(echo_needle, 5, "echoed")
        spinner = (
            wait_for("Thinking", 2, "spinner")
            or wait_for("working", 1, "spinner")
            or wait_for("Orchestrating", 1, "spinner")
        )
        first_text = wait_for(args.first_text, 30, "first_text")
        pump(master, 0.1, transcript)
        (evidence / "screen-running.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        done = wait_for(args.expect, args.timeout, "done")
        if done:
            time.sleep(2)
            pump(master, 0.2, transcript)
    finally:
        screen = screen_text(transcript, args.width, args.height)
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen)
    tool_visible = args.expect_tool is None or args.expect_tool in screen
    metrics = {
        "user_message_visible_ms": int((marks["echoed"] - marks["sent"]) * 1000) if echoed else None,
        "spinner_visible_ms": int((marks["spinner"] - marks["sent"]) * 1000) if spinner else None,
        "first_reply_visible_ms": int((marks["first_text"] - marks["sent"]) * 1000) if first_text else None,
        "reply_visible_ms": int((marks["done"] - marks["sent"]) * 1000) if done else None,
        "echoed": bool(echoed),
        "spinner": bool(spinner),
        "done": bool(done),
        "tool_visible": tool_visible,
        "max_echo_ms": args.max_echo_ms,
        "max_spinner_ms": args.max_spinner_ms,
        "max_first_text_ms": args.max_first_text_ms,
    }
    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    latest = Path(args.evidence_dir) / "dogfood-turn-probe-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(metrics))
    fast_enough = (
        metrics["user_message_visible_ms"] is not None
        and metrics["user_message_visible_ms"] <= args.max_echo_ms
        and metrics["spinner_visible_ms"] is not None
        and metrics["spinner_visible_ms"] <= args.max_spinner_ms
        and metrics["first_reply_visible_ms"] is not None
        and metrics["first_reply_visible_ms"] <= args.max_first_text_ms
    )
    return 0 if metrics["echoed"] and metrics["done"] and metrics["spinner"] and first_text and tool_visible and fast_enough else 1


if __name__ == "__main__":
    sys.exit(main())
