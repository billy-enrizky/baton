#!/usr/bin/env python3
"""Prove an Antigravity child tool call cannot split a streaming reply."""

from __future__ import annotations

import argparse
import json
import os
import pty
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

CHILD = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"

FAKE_AGY = '''#!/usr/bin/env python3
import json
import sys

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "acp-child-1", "update": value},
    })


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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-child-1"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "every "}})
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "__CHILD__:call_edit",
            "title": "Edit src/child.ts",
            "kind": "edit",
            "status": "in_progress",
        })
        update({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "__CHILD__:call_edit",
            "title": "Edit src/child.ts",
            "kind": "edit",
            "status": "completed",
        })
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "worker"}})
        update({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_root_read",
            "title": "Read README.md",
            "kind": "read",
            "status": "in_progress",
        })
        update({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_root_read",
            "title": "Read README.md",
            "kind": "read",
            "status": "completed",
        })
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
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
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-antigravity-child-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"antigravity-child-tool-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    fake_bin.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    agy = fake_bin / "agy"
    agy.write_text(FAKE_AGY.replace("__CHILD__", CHILD))
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    passed = False
    error = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"hello\r")
        if not wait_for_screen(
            master, "every worker", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the reply did not arrive as one block")
        pump(master, 0.8, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen.txt").write_text(text + "\n")
        checks.append(("reply stays one block", "every worker" in text))
        checks.append(("child tool row hidden", "child.ts" not in text))
        checks.append(("root tool row visible", "README.md" in text and "Read" in text))
        passed = all(ok for _, ok in checks)
        if not passed:
            error = "one or more screen checks failed"
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"\x1b")
            pump(master, 0.3, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "error": error,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
