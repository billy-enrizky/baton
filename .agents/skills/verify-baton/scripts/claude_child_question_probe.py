#!/usr/bin/env python3
"""Prove a Claude Task child question names its subagent in the real TUI."""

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

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_CLAUDE_LOG")


def send(value):
    print(json.dumps(value), flush=True)


def record(value):
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")


sys.stdin.readline()
send({
    "type": "assistant",
    "message": {
        "content": [
            {
                "type": "tool_use",
                "id": "toolu_parent",
                "name": "Task",
                "input": {"subagent_type": "Explore", "description": "Look around"},
            }
        ]
    },
})
send({
    "type": "control_request",
    "request_id": "req-child",
    "parent_tool_use_id": "toolu_parent",
    "request": {
        "subtype": "can_use_tool",
        "tool_name": "AskUserQuestion",
        "tool_use_id": "toolu_ask_1",
        "input": {
            "questions": [
                {
                    "header": "Approach",
                    "question": "Which approach?",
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
    "session_id": "claude-child-session",
})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-claude-child-question-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    for path in (home, workdir, bin_dir, claude_home):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("claude child question probe\n")
    log = root / "claude.log"

    evidence = Path(args.evidence_dir) / f"claude-child-question-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_home)
        env["BATON_CLAUDE_LOG"] = str(log)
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

    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen("Ask anything", args.timeout), "composer"
        for character in "ask me a question":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("question header", wait_for_screen("question 1/1 | Approach", args.timeout)))
        checks.append(
            (
                "child source visible",
                wait_for_screen("from subagent Explore", args.timeout),
            )
        )
        rendered = screen_text()
        checks.append(("option visible", "Simple" in rendered))
        os.write(master, b"\r")
        checks.append(("turn completed", wait_for_screen("answered", args.timeout)))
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
    outer = response.get("response", {}) if isinstance(response, dict) else {}
    inner = outer.get("response", {}) if isinstance(outer, dict) else {}
    checks.append(
        (
            "response keeps the tool use id",
            inner.get("toolUseID") == "toolu_ask_1",
        )
    )
    checks.append(
        (
            "response carries the selected label",
            "Simple"
            in json.dumps(inner.get("updatedInput", {}))
            or "Simple" in json.dumps(inner),
        )
    )
    (evidence / "screen.txt").write_text(screen_text())
    (evidence / "claude.log").write_text(logged)
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    latest = Path(args.evidence_dir) / "claude-child-question-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
