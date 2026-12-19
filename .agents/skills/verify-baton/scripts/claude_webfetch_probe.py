#!/usr/bin/env python3
"""Prove a Claude WebFetch row shows the fetched summary, not only the URL."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    send({
        "type": "assistant",
        "session_id": "webfetch-claude",
        "message": {"content": [
            {"type": "tool_use", "id": "call-fetch", "name": "WebFetch",
             "input": {"url": "https://example.com/page", "prompt": "summarize"}},
        ]},
    })
    send({
        "type": "user",
        "session_id": "webfetch-claude",
        "message": {"content": [
            {"type": "tool_result", "tool_use_id": "call-fetch", "is_error": False,
             "content": "Example page summary fetched."},
        ]},
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": "FETCH_DONE",
        "session_id": "webfetch-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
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
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-claude-webfetch-"))
    home = root / "home"
    project = root / "project"
    claude_dir = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_dir, bin_dir):
        path.mkdir()
    claude = bin_dir / "claude"
    claude.write_text(FAKE_CLAUDE)
    claude.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_dir),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            (
                "composer",
                wait_for_screen(master, "Ask anything", 20, transcript, args.width, args.height),
            )
        )
        os.write(master, b"hi\r")
        checks.append(
            (
                "turn done",
                wait_for_screen(master, "FETCH_DONE", 20, transcript, args.width, args.height),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        evidence = Path(args.evidence_dir) / f"claude-webfetch-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("row names WebFetch", "WebFetch" in compact))
        checks.append(
            ("row shows the summary", "WebFetchExamplepagesummaryfetched." in compact)
        )
        checks.append(("row does not show the raw URL", "https://example.com/page" not in compact))
        result = {
            "passed": all(ok for _, ok in checks),
            "binary": binary_identity(binary),
            "checks": [{"name": name, "passed": ok} for name, ok in checks],
            "evidence": str(evidence),
        }
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    for name, ok in checks:
        print(("PASS" if ok else "FAIL"), name)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
