#!/usr/bin/env python3
"""Prove a running MCP tool row shows the progress its task reports.

The fake Codex app server serves one short turn with an `mcpToolCall` item,
holds the turn open while it reports `item/mcpToolCall/progress`, then
completes it. The probe drives the real TUI and checks the progress line and
the final reply. It spends no model tokens and never touches the real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    print(json.dumps(value), flush=True)


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-1", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/started", "params": {"threadId": "native-t1", "item": {"type": "mcpToolCall", "id": "mcp-1", "server": "srv", "tool": "scan", "arguments": {}, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/mcpToolCall/progress", "params": {"threadId": "native-t1", "turnId": "turn-1", "itemId": "mcp-1", "message": "Scanning 12 of 30 partitions"}})
        time.sleep(1.2)
        send({"jsonrpc": "2.0", "method": "item/completed", "params": {"threadId": "native-t1", "item": {"type": "mcpToolCall", "id": "mcp-1", "server": "srv", "tool": "scan", "arguments": {}, "status": "completed"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "native-t1", "turnId": "turn-1", "itemId": "m", "delta": "fixture reply from codex"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "native-t1", "turn": {"id": "turn-1", "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": "fixture reply from codex"}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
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
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-mcp-progress-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (home / "config.json").write_text('{"defaultProvider":"codex"}\n')
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n'
    )
    codex.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess_env = dict(os.environ)
        subprocess_env["GIT_CONFIG_NOSYSTEM"] = "1"
        subprocess_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
        (root / "gitconfig").write_text("")
        subprocess.run(command, cwd=repo, env=subprocess_env, check=True, capture_output=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"mcp-progress-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        for character in "hello":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks["progress row"] = wait_for(
            master,
            "Scanning 12 of 30 partitions",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks["turn completed"] = wait_for(
            master,
            "fixture reply from codex",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        passed = all(checks.values())
        print(json.dumps({"passed": passed, "checks": checks, "evidence": str(evidence)}))
        return 0 if passed else 1
    finally:
        try:
            os.write(master, b"/quit\r")
            probe.pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            probe.reap(pid, 5)
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
