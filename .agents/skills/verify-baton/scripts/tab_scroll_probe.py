#!/usr/bin/env python3
"""Prove a Tab switch keeps each thread's transcript scroll position."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shlex
import shutil
import subprocess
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
)

LONG_LINES = [
    f"LONG_LINE_{index:03d} the transcript needs enough rows to scroll"
    for index in range(60)
]
LONG_ANSWER = "\n".join(LONG_LINES) + "\nLONG_END"
SHORT_ANSWER = "SHORT_DONE"

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


native_id = f"fake-native-{os.getpid()}"
turns = 0
long_answer = os.environ["BATON_PROBE_LONG_ANSWER"]
short_answer = os.environ["BATON_PROBE_SHORT_ANSWER"]

for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        answer = long_answer if turns == 1 else short_answer
        turn_id = f"fake-turn-{turns}"
        item_id = f"fake-message-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": item_id,
                "delta": answer,
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": item_id, "text": answer}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

INDICATOR = re.compile(r"↑ (\d+) lines above")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=24)
    parser.add_argument("--timeout", type=float, default=90.0)
    parser.add_argument("--max-tab-ms", type=int, default=250)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-tab-scroll-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"tab-scroll-probe-{int(time.time())}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    (repo / "README.md").write_text("tab scroll probe\n")
    env_git = os.environ.copy()
    env_git["GIT_AUTHOR_NAME"] = "probe"
    env_git["GIT_AUTHOR_EMAIL"] = "probe@example.com"
    env_git["GIT_COMMITTER_NAME"] = "probe"
    env_git["GIT_COMMITTER_EMAIL"] = "probe@example.com"
    subprocess.run(["git", "init", "-q"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=env_git, check=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["BATON_PROBE_LONG_ANSWER"] = LONG_ANSWER
        os.environ["BATON_PROBE_SHORT_ANSWER"] = SHORT_ANSWER
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            os.environ,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
    marks: dict[str, float] = {}

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def pump(seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.002)

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(0.002)
            if needle in read_screen():
                marks[key] = time.time()
                return True
        return False

    def send(text: str) -> None:
        for character in text:
            os.write(master, character.encode())
            pump(0.004)

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("the TUI did not show the composer")
        send("hi")
        os.write(master, b"\r")
        if not wait_for("LONG_END", args.timeout, "long_answer"):
            raise RuntimeError("the long answer did not land")
        send("/new second")
        os.write(master, b"\r")
        pump(0.3)
        send("hi")
        os.write(master, b"\r")
        if not wait_for(SHORT_ANSWER, args.timeout, "short_answer"):
            raise RuntimeError("the short answer did not land")

        # Back to the long thread from the short one.
        sent = time.time()
        os.write(master, b"\t")
        to_long = wait_for("LONG_END", args.max_tab_ms / 1000, "to_long")
        to_long_ms = int((marks["to_long"] - sent) * 1000) if to_long else None

        # Scroll three pages up in the long thread.
        for _ in range(3):
            os.write(master, b"\x1b[5~")
            pump(0.1)
        if not wait_for("lines above", 3.0, "scrolled"):
            raise RuntimeError("the long thread did not scroll")
        match = INDICATOR.search(read_screen())
        if not match:
            raise RuntimeError("the scroll indicator did not name a line count")
        indicator = f"↑ {match.group(1)} lines above"
        (evidence / "screen-long-scrolled.txt").write_text(read_screen() + "\n")

        # Leave for the short thread; it starts at the bottom.
        sent = time.time()
        os.write(master, b"\t")
        to_short = wait_for(SHORT_ANSWER, args.max_tab_ms / 1000, "to_short")
        to_short_ms = int((marks["to_short"] - sent) * 1000) if to_short else None
        short_screen = read_screen()
        short_clean = "lines above" not in short_screen
        (evidence / "screen-short.txt").write_text(short_screen + "\n")

        # Return to the long thread and require the same scroll position.
        sent = time.time()
        os.write(master, b"\t")
        restored = wait_for(indicator, args.max_tab_ms / 1000, "restored")
        restored_ms = int((marks["restored"] - sent) * 1000) if restored else None
        (evidence / "screen-long-restored.txt").write_text(read_screen() + "\n")

        # Home jumps to the top, and End returns to live output.
        sent = time.time()
        os.write(master, b"\x1b[H")
        top = wait_for("LONG_LINE_000", 3.0, "home_top")
        home_ms = int((marks["home_top"] - sent) * 1000) if top else None
        (evidence / "screen-home-top.txt").write_text(read_screen() + "\n")

        sent = time.time()
        os.write(master, b"\x1b[F")
        live = wait_for("LONG_END", 3.0, "live")
        end_ms = int((marks["live"] - sent) * 1000) if live else None
        (evidence / "screen-end-bottom.txt").write_text(read_screen() + "\n")

        summary = {
            "binary_sha256": binary_identity(binary),
            "cloud": False,
            "long_answer_seen": True,
            "short_answer_seen": True,
            "scroll_indicator": indicator,
            "to_long_ms": to_long_ms,
            "to_short_ms": to_short_ms,
            "restored_ms": restored_ms,
            "short_tab_starts_at_bottom": short_clean,
            "scroll_restored": restored,
            "home_to_top": top,
            "home_ms": home_ms,
            "end_to_bottom": live,
            "end_ms": end_ms,
            "back_to_live": live,
            "max_tab_ms": args.max_tab_ms,
            "screens": [
                "screen-long-scrolled.txt",
                "screen-short.txt",
                "screen-long-restored.txt",
                "screen-home-top.txt",
                "screen-end-bottom.txt",
            ],
        }
        passed = (
            to_long
            and to_short
            and short_clean
            and restored
            and top
            and live
            and (to_long_ms or 0) <= args.max_tab_ms
            and (to_short_ms or 0) <= args.max_tab_ms
            and (restored_ms or 0) <= args.max_tab_ms
        )
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "tab-scroll-probe-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
