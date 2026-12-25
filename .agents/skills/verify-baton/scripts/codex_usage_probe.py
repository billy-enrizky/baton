#!/usr/bin/env python3
"""Prove a Codex turn sums usage across every model response."""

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
from tui_probe import Screen, pump, reap, set_size, wait_for, walk_switch_flow  # noqa: E402

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

thread = "usage-thread"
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": thread, "path": None}}})
    elif method == "turn/start":
        turn = "usage-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "thread/tokenUsage/updated",
            "params": {
                "threadId": thread,
                "turnId": turn,
                "tokenUsage": {
                    "last": {"inputTokens": 550, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 20, "totalTokens": 570},
                    "total": {"inputTokens": 600, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 70, "totalTokens": 670},
                    "modelContextWindow": 128000,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "thread/tokenUsage/updated",
            "params": {
                "threadId": thread,
                "turnId": turn,
                "tokenUsage": {
                    "last": {"inputTokens": 550, "cachedInputTokens": 500, "cacheWriteInputTokens": 0, "outputTokens": 20, "totalTokens": 570},
                    "total": {"inputTokens": 1200, "cachedInputTokens": 1000, "cacheWriteInputTokens": 0, "outputTokens": 140, "totalTokens": 1340},
                    "modelContextWindow": 128000,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": thread,
                "turn": {
                    "id": turn,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "msg", "text": "done"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(
    master: int, needle: str, timeout: float, transcript: bytearray, width: int, height: int
) -> bool:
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
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-codex-usage-"))
    home = root / "home"
    project = root / "project"
    codex_home = root / "codex"
    bin_dir = root / "bin"
    for path in (home, project, codex_home, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CODEX_HOME=str(codex_home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    summary: dict = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 2.0, transcript)
        walk_switch_flow(master, "codex", transcript, effort=True, settle=0.5)
        os.write(master, b"hello\r")
        checks["turn completed"] = wait_screen(
            master, "done", 12, transcript, args.width, args.height
        )
        os.write(master, b"/usage this\r")
        checks["accumulated usage shown"] = wait_screen(
            master, "out 90, cache 87%", 8, transcript, args.width, args.height
        )
        screen = screen_text(transcript, args.width, args.height)
        checks["newest response alone is not shown"] = "out 70" not in screen
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"codex-usage-{int(time.time())}-{os.getpid()}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        summary = {"checks": checks, "passed": all(checks.values()), "evidence": str(evidence)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
