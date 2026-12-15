#!/usr/bin/env python3
"""Prove a long harness question pages in the real TUI and still answers."""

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

LONG_QUESTION = "\\n".join(
    [f"row {line:02} the quick brown fox jumps over the lazy dog" for line in range(1, 25)]
    + ["tail-marker"]
)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_CLAUDE_LOG")
question = os.environ["BATON_CLAUDE_QUESTION"]


def send(value):
    print(json.dumps(value), flush=True)


def record(value):
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")


sys.stdin.readline()
send({
    "type": "control_request",
    "request_id": "req-long",
    "request": {
        "subtype": "can_use_tool",
        "tool_name": "AskUserQuestion",
        "tool_use_id": "toolu_long",
        "input": {
            "questions": [
                {
                    "header": "Approach",
                    "question": question,
                    "options": [
                        {"label": "Simple", "description": "fewer parts"},
                        {"label": "Safe", "description": "keep the current setup"},
                    ],
                }
            ]
        },
    },
})
line = sys.stdin.readline()
if line:
    try:
        record(json.loads(line))
    except json.JSONDecodeError:
        record({"raw": line.strip()})
send({
    "type": "result",
    "subtype": "success",
    "result": "answered",
    "session_id": "claude-long-question",
})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=24)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-question-paging-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    for path in (home, workdir, bin_dir, claude_home):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("question paging probe\n")
    log = root / "claude.log"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_home)
        env["BATON_CLAUDE_LOG"] = str(log)
        env["BATON_CLAUDE_QUESTION"] = LONG_QUESTION
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()

    def screen_text() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if needle in screen_text():
                return True
        return False

    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for_screen("Ask anything", args.timeout)
        os.write(master, b"ask me a long question\r")
        checks["first page shown"] = wait_for_screen("page 1/", args.timeout)
        checks["first rows shown"] = wait_for_screen("row 01", 5)
        checks["tail waits"] = "tail-marker" not in screen_text()
        # xterm reports PageDown with the Alt modifier as CSI 6 ; 3 ~.
        for _ in range(8):
            os.write(master, b"\x1b[6;3~")
            pump(master, 0.15, transcript)
        checks["tail visible"] = wait_for_screen("tail-marker", 5)
        rendered = screen_text()
        checks["pager hint visible"] = "alt+pgup/pgdn" in rendered
        os.write(master, b"\r")
        checks["turn completed"] = wait_for_screen("answered", args.timeout)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    logged = log.read_text() if log.exists() else ""
    try:
        response = json.loads(logged.splitlines()[-1]) if logged.strip() else {}
    except (json.JSONDecodeError, IndexError):
        response = {}
    checks["answer keeps the tool use id"] = "toolu_long" in json.dumps(response)
    checks["answer carries the chosen label"] = "Simple" in json.dumps(response)
    evidence = Path(args.evidence_dir) / (
        f"question-paging-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text())
    (evidence / "claude.log").write_text(logged)
    summary = {
        "label": args.label,
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
