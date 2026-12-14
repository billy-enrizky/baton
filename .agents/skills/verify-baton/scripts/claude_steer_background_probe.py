#!/usr/bin/env python3
"""Prove a Claude steer asks the CLI to background a running foreground tool."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size, wait_for  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

log = open(os.environ["BATON_PROBE_LOG"], "a", encoding="utf-8")
if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

first = True
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    log.write(line + "\n")
    log.flush()
    value = json.loads(line)
    if first:
        first = False
        send({
            "type": "assistant",
            "session_id": "steer-background-probe",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "tool-1",
                    "name": "Bash",
                    "input": {"command": "sleep 30"},
                }],
            },
        })
        continue
    if value.get("type") == "control_request" and value.get("request", {}).get("subtype") == "background_tasks":
        send({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": value["request_id"],
                "response": {"backgrounded": True},
            },
        })
        send({
            "type": "result",
            "subtype": "success",
            "result": "steer backgrounded",
            "session_id": "steer-background-probe",
            "usage": {"input_tokens": 2, "output_tokens": 1},
        })
        break
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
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
    parser.add_argument("--height", type=int, default=36)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-claude-steer-background-"))
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_home, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    log = root / "claude-input.log"
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        BATON_PROBE_LOG=str(log),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
        VISUAL="/bin/true",
        EDITOR="/bin/true",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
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
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 2.0, transcript)
        os.write(master, b"start a long command\r")
        checks["tool row"] = wait_screen(
            master,
            "Bash  sleep 30",
            12,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"change direction\r")
        checks["steer result"] = wait_screen(
            master,
            "steer backgrounded",
            15,
            transcript,
            args.width,
            args.height,
        )
        lines = log.read_text().splitlines() if log.exists() else []
        parsed = []
        for line in lines:
            try:
                parsed.append(json.loads(line))
            except json.JSONDecodeError:
                continue
        checks["steer reached claude"] = any(
            value.get("type") == "user"
            and value.get("message", {}).get("content", [{}])[0].get("text")
            == "change direction"
            for value in parsed
        )
        checks["background request"] = any(
            value.get("type") == "control_request"
            and value.get("request", {}).get("subtype") == "background_tasks"
            and value.get("request", {}).get("tool_use_id") == "tool-1"
            for value in parsed
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"claude-steer-background-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
        if log.exists():
            (evidence / "claude-input.log").write_text(log.read_text())
        summary = {
            "checks": checks,
            "binary": binary_identity(binary),
            "passed": all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
