#!/usr/bin/env python3
"""Prove an MCP tool row renders keyed arguments with an inline include list.

A fake Codex app-server answers one turn with an mcpToolCall item whose
arguments carry a query and a string array. The TUI must show the keyed
detail while the call runs and keep it after the call completes. Zero
network and zero key.
"""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

EXPECTED = 'include: ["src/a.rs","src/b.rs"], query: docs'

FAKE_WRAPPER = '''#!/usr/bin/env python3
import json
import sys

if "app-server" not in sys.argv:
    print("wrapper 1.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


native_id = "fake-mcp-args-codex"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn_id = "fake-mcp-args-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        item = {
            "type": "mcpToolCall",
            "id": "mcp-args-1",
            "server": "docs",
            "tool": "search",
            "arguments": {"query": "docs", "include": ["src/a.rs", "src/b.rs"]},
        }
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {"threadId": native_id, "item": {**item, "status": "inProgress"}},
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {"threadId": native_id, "item": {**item, "status": "completed"}},
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": "fake-mcp-args-message",
                "delta": "MCP_ARGS_OK",
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "fake-mcp-args-message", "text": "MCP_ARGS_OK"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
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
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-mcp-args-"))
    home = root / "home"
    workdir = root / "work"
    tools = root / "tools"
    evidence = Path(args.evidence_dir) / f"mcp-args-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    tools.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    wrapper = tools / "wrapper"
    wrapper.write_text(FAKE_WRAPPER)
    wrapper.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({
            "defaultProvider": "codex",
            "defaultMode": "single",
            "commandOverrides": {"codex": [str(wrapper)]},
        })
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["PATH"] = "/usr/bin:/bin"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    passed = False
    error = None
    exit_code = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"hello\r")
        if not wait_for_screen(
            master, EXPECTED, args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the tool row did not render the keyed arguments")
        if not wait_for_screen(
            master, "MCP_ARGS_OK", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the turn did not complete")
        pump(master, 0.5, transcript)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-passed.txt").write_text(text + "\n")
        if "docs/search" not in text:
            raise RuntimeError("the tool row lost its name")
        if EXPECTED not in text:
            raise RuntimeError("the completed tool row lost its keyed arguments")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            if passed:
                os.write(master, b"\x1b")
                pump(master, 0.3, transcript)
                os.write(master, b"/quit\r")
                pump(master, 0.5, transcript)
            else:
                os.write(master, b"\x03\x03")
                pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "expected": EXPECTED,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
