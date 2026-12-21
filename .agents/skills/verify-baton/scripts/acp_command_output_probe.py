#!/usr/bin/env python3
"""Prove ACP command, search, and fetch rows show settled text."""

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

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import sys
import time

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

def update(value):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "acp-output-1", "update": value}})

def start(call_id, title, kind, raw_input):
    update({
        "sessionUpdate": "tool_call",
        "toolCallId": call_id,
        "title": title,
        "kind": kind,
        "status": "pending",
        "rawInput": raw_input,
    })

def status_only(call_id, status):
    update({
        "sessionUpdate": "tool_call_update",
        "toolCallId": call_id,
        "status": status,
    })

def partial(call_id, status, raw_output, content=None):
    value = {
        "sessionUpdate": "tool_call_update",
        "toolCallId": call_id,
        "status": status,
        "rawOutput": raw_output,
    }
    if content is not None:
        value["content"] = content
    update(value)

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-output-1"}})
    elif method in {"session/resume", "session/load", "session/set_model", "session/set_mode", "session/set_config_option"}:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        start("content-shell", "Run false", "execute", {"command": "false"})
        partial("content-shell", "running", {"stdout": "working..."})
        time.sleep(1.0)
        partial(
            "content-shell",
            "failed",
            {"exit_code": 1},
            [{"type": "content", "content": {"type": "text", "text": "boom: permission denied"}}],
        )
        start("stderr-shell", "Run npm test", "execute", {"command": "npm test"})
        partial(
            "stderr-shell",
            "failed",
            {
                "stdout": "compiled 3 files\n",
                "stderr": "error TS2304: Cannot find name 'x'\n",
                "exit_code": 2,
            },
        )
        start("byte-shell", "Run bytes", "execute", {"command": "bytes"})
        partial(
            "byte-shell",
            "failed",
            {
                "stdout": [98, 117, 105, 108, 116, 10],
                "stderr": "warn\n",
                "exit_code": 1,
            },
        )
        start("wrapped-byte-shell", "Run wrapped", "execute", {"command": "wrapped"})
        partial(
            "wrapped-byte-shell",
            "failed",
            {
                "content": {
                    "stdout": [111, 117, 116, 10],
                    "stderr": "err\n",
                }
            },
        )
        start("array-shell", "Run array", "execute", {"command": "array"})
        partial(
            "array-shell",
            "failed",
            {
                "content": [
                    {"stdout": [111, 117, 116, 10]},
                    {"stderr": "err\n"},
                ]
            },
        )
        start("prompt-shell", "Run prompt", "execute", {"command": "prompt"})
        partial(
            "prompt-shell",
            "failed",
            {
                "output_for_prompt": "prompt\n",
                "stderr": "err\n",
            },
        )
        start("nested-array-shell", "Run nested", "execute", {"command": "nested"})
        partial(
            "nested-array-shell",
            "failed",
            {
                "content": [
                    {"content": {"stdout": [111, 117, 116, 10]}},
                    {"content": {"stderr": "err\n"}},
                ]
            },
        )
        start("latest-shell", "Run latest", "execute", {"command": "latest"})
        partial(
            "latest-shell",
            "completed",
            {
                "content": [
                    {"stdout": "first\n"},
                    {"stdout": "second\n"},
                ]
            },
        )
        start("string-shell", "Run string", "execute", "stringcmd")
        partial("string-shell", "completed", {"stdout": "ok\n"})
        start("last-shell", "Run last", "execute", {"command": "last"})
        partial("last-shell", "running", {"stdout": "kept\n"})
        status_only("last-shell", "completed")
        start("nel-shell", "Run nel", "execute", {"command": "nel"})
        partial("nel-shell", "failed", {"stdout": "web: FAIL\u0085api: PASS"})
        start("progress-shell", "Run progress", "execute", {"command": "progress"})
        partial(
            "progress-shell",
            "completed",
            {"stdout": "download 10%\rdownload 55%\rdownload 100%"},
        )
        start("erase-shell", "Run erase", "execute", {"command": "erase"})
        partial("erase-shell", "completed", {"stdout": "older...\r\u001b[Kdone"})
        start("charset-shell", "Run charset", "execute", {"command": "charset"})
        partial("charset-shell", "completed", {"stdout": "\u001b(BRETAINED\n"})
        start("search-output", "Search for marker", "search", {"query": "SYNC_MARKER"})
        partial("search-output", "completed", {"content": "found SYNC_MARKER"})
        start("fetch-title", "Fetch: https://example.test", "fetch", {"url": "https://example.test"})
        partial("fetch-title", "completed", {"content": "Example page text"})
        start(
            "sanitize-shell",
            "Run command",
            "execute",
            {"command": "\u001b[31mprintf\u001b[0m\nhello"},
        )
        partial("sanitize-shell", "completed", {"stdout": "clean\n"})
        start("long-shell", "x" * 400, "execute", {"command": "x" * 400})
        partial("long-shell", "completed", {"stdout": "done\n"})
        start(
            "update-steps-1",
            "Run update_steps",
            "other",
            {
                "steps": [
                    {"title": "Create a.txt", "status": "in_progress"},
                    {"title": "Create b.txt", "status": "pending"},
                ]
            },
        )
        partial("update-steps-1", "completed", {})
        time.sleep(0.8)
        start(
            "update-steps-2",
            "Run update_steps",
            "other",
            {
                "steps": [
                    {"title": "Create a.txt", "status": "done"},
                    {"title": "Create b.txt", "status": "in_progress"},
                ]
            },
        )
        partial("update-steps-2", "completed", {})
        time.sleep(0.8)
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OUTPUT_DONE"}})
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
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
    parser.add_argument("--height", type=int, default=55)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-acp-output-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    agy = bin_dir / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)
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
                "live output",
                wait_for_screen(master, "working...", 20, transcript, args.width, args.height),
            )
        )
        checks.append(
            (
                "turn done",
                wait_for_screen(master, "OUTPUT_DONE", 20, transcript, args.width, args.height),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        turn_evidence = Path(args.evidence_dir) / f"acp-command-output-turn-{int(time.time())}"
        turn_evidence.mkdir(parents=True, exist_ok=True)
        (turn_evidence / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("content output", "Runfalseboom:permissiondenied" in compact))
        checks.append(
            (
                "stdout and stderr output",
                "Runnpmtestcompiled3files|errorTS2304:Cannotfindname'x'" in compact,
            )
        )
        checks.append(("byte output", "Runbytesbuilt|warn" in compact))
        checks.append(("wrapped byte output", "Runwrappedout|err" in compact))
        checks.append(("array output", "Runarrayout|err" in compact))
        checks.append(("nested array output", "Runnestedout|err" in compact))
        checks.append(
            (
                "latest array stream",
                "Runlatestsecond" in compact and "Runlatestfirst" not in compact,
            )
        )
        checks.append(("string command", "Runstringstringcmd|ok" in compact))
        checks.append(("last output", "Runlastkept" in compact))
        checks.append(
            (
                "next-line output",
                "Runnelapi:PASS" in compact and "Runnelweb:FAIL" not in compact,
            )
        )
        checks.append(
            (
                "last carriage-return frame",
                "Runprogressdownload100%" in compact
                and "download10%" not in compact
                and "download55%" not in compact,
            )
        )
        checks.append(
            (
                "erased line shows only the final text",
                "Runerasedone" in compact and "Runeraseolder" not in compact,
            )
        )
        checks.append(
            (
                "charset reset removed",
                "RuncharsetRETAINED" in compact and "RuncharsetBRETAINED" not in compact,
            )
        )
        checks.append(("prompt and stderr output", "Runpromptprompt|err" in compact))
        checks.append(("search output", "SearchformarkerfoundSYNC_MARKER" in compact))
        checks.append(("fetch title", "Fetch:https://example.testExamplepagetext" in compact))
        checks.append(("no generic fetch title", "Searchedfiles" not in compact))
        checks.append(
            (
                "sanitized command",
                "Runcommandprintf|clean" in compact
                and "printfhello" not in compact,
            )
        )
        checks.append(("long command capped", "x" * 200 in compact and "x" * 201 not in compact))
        checks.append(("no command escape", b"\x1b[31mprintf" not in bytes(transcript)))
        checks.append(("update_steps is not a tool row", "Runupdate_steps" not in compact))
        os.write(master, b"/plan\r")
        checks.append(
            (
                "plan overlay opens",
                wait_for_screen(
                    master,
                    "\u2713 Create a.txt",
                    10,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        plan_compact = "".join(screen_text(transcript, args.width, args.height).split())
        checks.append(
            (
                "plan overlay steps",
                "plan|1/2done" in plan_compact
                and "\u2713Createa.txt" in plan_compact
                and "\u25b8Createb.txt" in plan_compact,
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    evidence = Path(args.evidence_dir) / f"acp-command-output-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
    passed = all(ok for _, ok in checks)
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
