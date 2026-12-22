#!/usr/bin/env python3
"""Prove a clean ACP background exit drops and a failed one keeps its row."""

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
import time

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

SESSION = "acp-bg-exit-1"
LOG = os.environ.get("BATON_ACP_BACKGROUND_LOG")


def note(message):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as handle:
            handle.write(message + "\n")


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(update):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": SESSION, "update": update},
    })


prompt_id = None
prompts = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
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
        prompts += 1
        note(f"prompt {prompts}")
        if prompts > 1:
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "SECOND_DONE"},
            })
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            continue
        prompt_id = request_id
        update({
            "sessionUpdate": "state_update",
            "state": "running",
            "background": [{"type": "terminal", "terminalId": "term-1"}],
        })
        update({
            "sessionUpdate": "terminal_update",
            "terminalId": "term-1",
            "command": "sleep 60",
        })
        time.sleep(1.0)
        update({
            "sessionUpdate": "terminal_update",
            "terminalId": "term-1",
            "exitStatus": {"code": 0},
        })
        update({
            "sessionUpdate": "state_update",
            "state": "running",
            "background": [{"type": "terminal", "terminalId": "term-2"}],
        })
        update({
            "sessionUpdate": "terminal_update",
            "terminalId": "term-2",
            "command": "npm run build",
        })
        time.sleep(1.0)
        update({
            "sessionUpdate": "terminal_update",
            "terminalId": "term-2",
            "exitStatus": {"exitCode": 3},
        })
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "BACKGROUND_DONE"},
        })
        time.sleep(1.0)
        update({
            "sessionUpdate": "state_update",
            "state": "idle",
            "stopReason": "end_turn",
            "background": [{"type": "terminal", "terminalId": "term-2"}],
        })
        if prompt_id is not None:
            send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
            prompt_id = None
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def wait_screen(
    master: int,
    needle: str,
    timeout: float,
    transcript: bytearray,
    width: int,
    height: int,
    absent: bool = False,
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if (needle not in "\n".join(screen.lines())) == absent:
            return True
        time.sleep(0.05)
    return False


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_file(path: Path, needle: str, timeout: float) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if path.exists() and needle in path.read_text(encoding="utf-8", errors="replace"):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-acp-bg-exit-"))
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
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_ACP_BACKGROUND_LOG=str(root / "harness.log"),
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    final_text = ""
    try:
        checks["ready"] = wait_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        pump(master, 1.5, transcript)
        os.write(master, b"run a background command\r")
        checks["background row shown"] = wait_screen(
            master, "sleep 60", args.timeout, transcript, args.width, args.height
        )
        pump(master, 0.2, transcript)
        shown = screen_text(transcript, args.width, args.height)
        checks["row present before exit"] = "sleep 60" in shown
        checks["row dropped at exit"] = wait_screen(
            master, "sleep 60", 2.5, transcript, args.width, args.height, absent=True
        )
        pump(master, 0.2, transcript)
        after_exit = screen_text(transcript, args.width, args.height)
        checks["drop happens before turn end"] = "BACKGROUND_DONE" not in after_exit
        checks["failed row shown"] = wait_screen(
            master, "npm run build", 4.0, transcript, args.width, args.height
        )
        checks["failed row names the exit"] = wait_screen(
            master, "exit 3", 4.0, transcript, args.width, args.height
        )
        checks["turn settled"] = wait_screen(
            master, "background task(s) failed", args.timeout, transcript, args.width, args.height
        )
        final_text = screen_text(transcript, args.width, args.height)
        checks["reply visible"] = "BACKGROUND_DONE" in final_text
        checks["failed row survives completion"] = (
            "npm run build" in final_text and "exit 3" in final_text
        )
        checks["failed row is not running"] = (
            "background task(s) running" not in final_text
            and "background task(s) failed" in final_text
        )
        os.write(master, b"again\r")
        checks["next prompt reaches the harness"] = wait_file(
            root / "harness.log", "prompt 2", args.timeout
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / f"acp-background-exit-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen-before-exit.txt").write_text(shown + "\n")
    (evidence / "screen-after-exit.txt").write_text(after_exit + "\n")
    (evidence / "screen-final.txt").write_text(final_text + "\n")
    summary = {
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    harness_log = root / "harness.log"
    if harness_log.exists():
        (evidence / "harness.log").write_bytes(harness_log.read_bytes())
    print(json.dumps(summary["checks"]))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
