#!/usr/bin/env python3
"""Prove a table too narrow for a grid renders as readable field records."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

REPLY = """| Owner | State | Branch | Commit | Checks | Note |
| --- | --- | --- | --- | --- | --- |
| alice | ready | main | abc1234 | green | ship it |

after the table
"""

FAKE_CLAUDE = '''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

reply = """__REPLY__"""

for _line in sys.stdin:
    print(json.dumps({
        "type": "stream_event",
        "session_id": "table-records-claude",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "table-records-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=36)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-table-records-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE.replace("__REPLY__", REPLY))
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("table records probe\n")

    evidence = Path(args.evidence_dir) / f"table-records-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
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
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        for character in "show the table":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("turn completed", wait_for_screen(master, "ship it", args.timeout, transcript, args.width, args.height)))
        time.sleep(0.5)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        checks.append(("owner record", "Owner: alice" in rendered))
        checks.append(("state record", "State: ready" in rendered))
        checks.append(("commit record", "Commit: abc1234" in rendered))
        checks.append(("checks record", "Checks: green" in rendered))
        checks.append(("note record", "Note: ship it" in rendered))
        checks.append(("following prose", "after the table" in rendered))
        checks.append(("raw header absent", "| Owner |" not in rendered))
        checks.append(("grid separator absent", "┼" not in rendered))
        checks.append(("raw rule absent", "| ---" not in rendered))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    assistant_messages = None
    try:
        connection = sqlite3.connect(f"file:{home / 'baton.sqlite'}?mode=ro", uri=True)
        try:
            assistant_messages = int(
                connection.execute(
                    "SELECT count(*) FROM messages WHERE role = 'assistant'"
                ).fetchone()[0]
            )
        finally:
            connection.close()
    except sqlite3.Error:
        assistant_messages = None
    checks.append(("one stored assistant message", assistant_messages == 1))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "assistant_messages": assistant_messages,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "table-records-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
