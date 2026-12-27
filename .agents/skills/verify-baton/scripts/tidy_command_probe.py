#!/usr/bin/env python3
"""Prove the TUI command row applies the shell setup rules to a live turn."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

CALLS = [
    ("tidy-1", "# setup comment\ncargo tidy-comment"),
    ("tidy-2", "set -euo pipefail\ncargo tidy-set"),
    ("tidy-3", 'set -e && FOO="x y" cargo tidy-inline'),
    ("tidy-4", "SHA=`git rev-parse --short HEAD` pnpm tidy-backtick"),
    ("tidy-5", "NODE_ENV=production \\\n  pnpm tidy-continued"),
    ("tidy-6", "cd /repo &&\nFALSE=1 cargo tidy-multiline"),
    ("tidy-7", "FOO=1\nBAR=2"),
    ("tidy-8", 'cd "C:\\Program Files\\" && cargo tidy-windows'),
    ("tidy-9", "cd /repo &&"),
    ("tidy-10", "DIR=my\\ dir node tidy-escape"),
]

EXPECTED = {
    "comment setup": "✓ shell  cargo tidy-comment",
    "set setup": "✓ shell  cargo tidy-set",
    "inline set": "✓ shell  cargo tidy-inline",
    "backtick value": "✓ shell  pnpm tidy-backtick",
    "continued setup": "✓ shell  pnpm tidy-continued",
    "multiline setup": "✓ shell  cargo tidy-multiline",
    "assignment only": "✓ shell  FOO=1",
    "windows cd": "✓ shell  cargo tidy-windows",
    "setup only": "✓ shell  cd /repo &&",
    "escaped assignment": "✓ shell  node tidy-escape",
}

FORBIDDEN = [
    "# setup comment",
    "set -euo pipefail",
    "SHA=",
    "NODE_ENV=",
    "FALSE=1",
    "BAR=2",
    "Program Files",
    "DIR=my",
]

REPLY = "TIDY_ROWS_DONE"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

CALLS = json.loads(__CALLS__)
REPLY = "__REPLY__"

for _line in sys.stdin:
    for call_id, command in CALLS:
        print(json.dumps({
            "type": "assistant",
            "session_id": "tidy-claude",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": call_id,
                    "name": "shell",
                    "input": {"command": command},
                }],
            },
        }), flush=True)
        time.sleep(0.15)
        print(json.dumps({
            "type": "user",
            "session_id": "tidy-claude",
            "message": {
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": call_id,
                    "is_error": False,
                }],
            },
        }), flush=True)
        time.sleep(0.15)
    print(json.dumps({
        "type": "stream_event",
        "session_id": "tidy-claude",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": REPLY},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": REPLY,
        "session_id": "tidy-claude",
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
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=48)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-tidy-command-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(
        FAKE_CLAUDE.replace("__CALLS__", repr(json.dumps(CALLS))).replace(
            "__REPLY__", REPLY
        )
    )
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("tidy command probe\n")

    evidence = Path(args.evidence_dir) / f"tidy-command-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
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
        ready = wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        checks.append(("composer", ready))
        assert ready, "composer"
        for character in "show tidy rows":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        completed = wait_for_screen(
            master, REPLY, args.timeout, transcript, args.width, args.height
        )
        checks.append(("turn completed", completed))
        time.sleep(0.4)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        rows = rendered.splitlines()
        for name, expected in EXPECTED.items():
            checks.append((name, expected in rows))
        for forbidden in FORBIDDEN:
            checks.append((f"hidden {forbidden}", forbidden not in rendered))
        shell_rows = [line for line in rows if line.startswith("✓ shell")]
        checks.append(
            (
                "no extra or raw shell rows",
                sorted(shell_rows) == sorted(EXPECTED.values()),
            )
        )
        checks.append(
            (
                "setup-only row appears once",
                rows.count("✓ shell  cd /repo &&") == 1,
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    rendered = screen_text(transcript, args.width, args.height)
    (evidence / "screen.txt").write_text(rendered)
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "tidy-command-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
