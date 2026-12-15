#!/usr/bin/env python3
"""Prove an ACP elicitation form maps the selected title to its const value."""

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
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

SESSION = "acp-elicitation-1"
log = os.environ.get("BATON_ELICITATION_LOG")
prompt_id = None


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    if log:
        with open(log, "w", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")


def update(update):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": SESSION, "update": update},
    })


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if request_id == "elicit-1" and method is None:
        record({"response": frame.get("result")})
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        if prompt_id is not None:
            send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
            prompt_id = None
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": SESSION}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        prompt_id = request_id
        update({"sessionUpdate": "state_update", "state": "running"})
        send({
            "jsonrpc": "2.0",
            "id": "elicit-1",
            "method": "elicitation/create",
            "params": {
                "mode": "form",
                "message": "1 question",
                "requestedSchema": {
                    "properties": {
                        "q1": {
                            "type": "string",
                            "title": "Which approach?",
                            "oneOf": [
                                {"const": "1", "title": "Simple", "description": "fewer parts"},
                                {"const": "2", "title": "Safe", "description": "keep the setup"}
                            ]
                        },
                        "q1_other": {"type": "string", "title": "Other"}
                    }
                }
            }
        })
    elif request_id is not None and method is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-elicitation-"))
    home = root / "home"
    work = root / "work"
    bin_dir = root / "bin"
    for path in (home, work, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    agy = bin_dir / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "antigravity",
                "defaultMode": "single",
                "notifications": {"bell": False},
            }
        )
        + "\n"
    )
    log = root / "elicitation.log"
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_ELICITATION_LOG=str(log),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()

    def screen_text() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in screen_text():
                return True
            time.sleep(0.05)
        return False

    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for_screen("Ask anything", args.timeout)
        pump(master, 1.5, transcript)
        os.write(master, b"ask me\r")
        checks["question shown"] = wait_for_screen("Which approach?", args.timeout)
        checks["options shown"] = wait_for_screen("Safe", args.timeout)
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        while time.time() < deadline and not log.exists():
            pump(master, 0.1, transcript)
        response = {}
        if log.exists() and log.read_text().strip():
            recorded = json.loads(log.read_text().splitlines()[-1]).get("response")
            response = recorded if isinstance(recorded, dict) else {}
        checks["accept sent"] = response.get("action") == "accept"
        checks["const mapped from title"] = response.get("content", {}).get("q1") == "2"
        checks["turn completed"] = wait_for_screen("Ask anything", args.timeout)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / (
        f"antigravity-elicitation-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text())
    if log.exists():
        (evidence / "elicitation.log").write_text(log.read_text())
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
