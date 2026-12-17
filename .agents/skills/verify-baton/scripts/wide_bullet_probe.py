#!/usr/bin/env python3
"""Prove a markdown bullet keeps its message on a terminal that draws it wide."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FIRST = "first bullet stays whole"
SECOND = "second bullet stays whole"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    for text, pause in (
        ("- __FIRST__", 0.05),
        ("\n- __SECOND__", 0.1),
    ):
        print(json.dumps({
            "type": "stream_event",
            "session_id": "wide-bullet",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": text},
            },
        }), flush=True)
        time.sleep(pause)
    reply = "- __FIRST__\n- __SECOND__"
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "wide-bullet",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''.replace("__FIRST__", FIRST).replace("__SECOND__", SECOND)


def wide_screen(transcript: bytearray, width: int, height: int) -> Screen:
    screen = Screen(width, height, wide_bullets=True)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return screen


def wait_for_screen(master, needle, timeout, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        screen = wide_screen(transcript, width, height)
        if any(needle in "".join(row) for row in screen.grid):
            return True
    return False


def bullet_rows(screen: Screen) -> list[tuple[int, int, str, str]]:
    hits = []
    for y, row in enumerate(screen.grid):
        for x, char in enumerate(row):
            if char == "•":
                hits.append((x, y, "".join(row[x + 2 :]), row[x + 1]))
    return hits


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir).resolve() / f"wide-bullet-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="baton-wide-bullet-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_config = root / "claude"
    for path in (home, workdir, bin_dir, claude_config):
        path.mkdir()
    (workdir / "README.md").write_text("# bullets\n")
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_config)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--yolo",
                "--mode",
                "single",
                "-p",
                "claude",
                "-m",
                "claude-test",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the TUI never became ready")
        os.write(master, b"show the list\r")
        if not wait_for_screen(
            master, SECOND, args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the reply never arrived")
        pump(master, 0.5, transcript)
        screen = wide_screen(transcript, args.width, args.height)
        rendered = "\n".join(screen.lines())
        (evidence / "wide-bullet-screen.txt").write_text(rendered + "\n")
        (evidence / "transcript.bin").write_bytes(bytes(transcript))

        hits = bullet_rows(screen)
        first = next((hit for hit in hits if hit[2].lstrip().startswith(FIRST)), None)
        second = next((hit for hit in hits if hit[2].lstrip().startswith(SECOND)), None)
        checks = [
            ("first bullet is on screen", first is not None),
            ("second bullet is on screen", second is not None),
            (
                "the bullet owns two columns",
                first is not None and second is not None and first[3] == "" and second[3] == "",
            ),
            (
                "the first message starts in the next cell",
                first is not None and first[2].startswith(FIRST),
            ),
            (
                "the second message starts in the next cell",
                second is not None and second[2].startswith(SECOND),
            ),
        ]
        result = {"binary": binary_identity(binary), **dict(checks)}
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result))
        return 0 if all(flag for _, flag in checks) else 1
    finally:
        os.write(master, b"/quit\r")
        reap(pid, 5.0)


if __name__ == "__main__":
    sys.exit(main())
