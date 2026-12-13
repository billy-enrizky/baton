#!/usr/bin/env python3
"""Prove a staged file reaches Codex as a mention input.

The fake Codex app server logs turn/start. The probe starts the real TUI in
single mode, stages notes.txt with /file, sends a prompt, and checks the input
has one mention item and a text item without the marker. It spends no model
tokens and never touches the real store.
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
import os
import sys
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = Path(os.environ["BATON_FILE_MENTION_LOG"])


def send(value):
    print(json.dumps(value), flush=True)


def record(method, params):
    with log.open("a") as handle:
        handle.write(json.dumps({"method": method, "params": params}) + "\n")


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    record(method, params)
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "file-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-1", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "file-t1", "turnId": "turn-1", "itemId": "m", "delta": "OK"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "file-t1", "turn": {"id": "turn-1", "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": "OK"}]}}})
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
        time.sleep(0.02)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-codex-file-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (repo / "notes.txt").write_text("the hidden word is ORCHID\n")
    log = root / "codex.log"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n'
    )
    codex.chmod(0o755)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_FILE_MENTION_LOG"] = str(log)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary), "--mode", "single"], env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"codex-file-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/file notes.txt\r")
        probe.pump(master, 0.5, transcript)
        for character in "summarize":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks["turn completed"] = wait_for(
            master, "OK", args.timeout, transcript, args.width, args.height
        )
        checks["file in transcript"] = "file: notes.txt" in screen_text(
            transcript, args.width, args.height
        )
        calls = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
        turns = [call for call in calls if call["method"] == "turn/start"]
        mention = None
        text = None
        if turns:
            for item in turns[0]["params"].get("input", []):
                if item.get("type") == "mention":
                    mention = item
                if item.get("type") == "text":
                    text = item.get("text")
        checks["mention input"] = bool(
            mention
            and mention.get("name") == "notes.txt"
            and str(mention.get("path", "")).endswith("notes.txt")
            and not str(mention.get("path", "")).startswith("/")
        )
        checks["marker removed"] = text == "summarize"
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {
            "checks": checks,
            "passed": passed,
            "mention": mention,
            "text": text,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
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
