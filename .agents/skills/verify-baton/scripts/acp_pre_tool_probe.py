#!/usr/bin/env python3
"""Prove an ACP pre-tool reply stays above its tool row and out of the final answer."""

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

PRE = "PRE_TOOL_REPLY_MARKER"
TOOL = "TOOL_ROW_MARKER"
POST = "POST_TOOL_REPLY_MARKER"

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

SESSION = "acp-pre-tool-1"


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
        prompt_id = request_id
        update({
            "sessionUpdate": "agent_message_chunk",
            "messageId": "message-1",
            "content": {"type": "text", "text": "PRE_TOOL_REPLY_MARKER"},
        })
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "tool-1",
            "title": "bash echo TOOL_ROW_MARKER",
            "status": "in_progress",
        })
        update({
            "sessionUpdate": "agent_message_chunk",
            "messageId": "message-2",
            "content": {"type": "text", "text": "POST_TOOL_REPLY_MARKER"},
        })
        hold = float(os.environ.get("BATON_ACP_HOLD_MS", "0")) / 1000.0
        if hold > 0:
            time.sleep(hold)
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        if prompt_id is not None:
            send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
            prompt_id = None
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def wait_screen(
    master: int, needle: str, timeout: float, transcript: bytearray, width: int, height: int
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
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
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-acp-pre-tool-"))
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
        BATON_ACP_HOLD_MS="2500",
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    evidence = Path(args.evidence_dir) / f"acp-pre-tool-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    screen_text = ""
    try:
        checks["ready"] = wait_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height)
        pump(master, 1.5, transcript)
        os.write(master, b"run the pre-tool probe\r")
        checks["post tool reply"] = wait_screen(
            master, POST, args.timeout, transcript, args.width, args.height
        )
        pump(master, 0.3, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        live_text = "\n".join(screen.lines())
        pre = live_text.find(PRE)
        tool = live_text.find(TOOL)
        post = live_text.find(POST)
        checks["pre above tool"] = pre >= 0 and tool >= 0 and pre < tool
        checks["tool above post"] = tool >= 0 and post >= 0 and tool < post
        checks["pre appears once live"] = live_text.count(PRE) == 1
        (evidence / "screen-live.txt").write_text(live_text + "\n")
        checks["turn finished"] = wait_screen(
            master, "turn 1 done", args.timeout, transcript, args.width, args.height
        )
        pump(master, 0.5, transcript)
        final = Screen(args.width, args.height)
        final.feed(bytes(transcript).decode("utf-8", "replace"))
        screen_text = "\n".join(final.lines())
        final_pre = screen_text.find(PRE)
        final_tool = screen_text.find(TOOL)
        final_post = screen_text.find(POST)
        checks["pre persisted above tool"] = (
            final_pre >= 0 and final_tool >= 0 and final_pre < final_tool
        )
        checks["tool persisted above post"] = (
            final_tool >= 0 and final_post >= 0 and final_tool < final_post
        )
        checks["pre persisted once"] = screen_text.count(PRE) == 1
        checks["post persisted once"] = screen_text.count(POST) == 1
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    (evidence / "screen.txt").write_text(screen_text + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    summary = {
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary["checks"]))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
