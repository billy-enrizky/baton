#!/usr/bin/env python3
"""Prove a Codex file change names a creation and a deletion in the TUI."""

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

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

thread = "file-op-thread"

def change(call_id, path, kind, diff):
    item = {
        "type": "fileChange",
        "id": call_id,
        "status": "inProgress",
        "changes": [{"path": path, "kind": {"type": kind}, "diff": diff}],
    }
    send({"jsonrpc": "2.0", "method": "item/started", "params": {"threadId": thread, "item": item}})
    item["status"] = "completed"
    send({"jsonrpc": "2.0", "method": "item/completed", "params": {"threadId": thread, "item": item}})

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
        turn = "file-op-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn, "status": "inProgress"}}})
        change("call-add", "created.txt", "add", "one\ntwo\n")
        change("call-update", "updated.txt", "update", "@@ -1 +1 @@\n-old\n+new\n")
        change("call-delete", "gone.txt", "delete", "gone\n")
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": thread,
                "turn": {
                    "id": turn,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "msg", "text": "FILES_DONE"}],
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
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-codex-file-op-"))
    home = root / "home"
    project = root / "project"
    codex_home = root / "codex"
    bin_dir = root / "bin"
    for path in (home, project, codex_home, bin_dir):
        path.mkdir()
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
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "codex", "-m", "gpt-5.5-codex"],
            env,
        )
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
                "turn done",
                wait_for_screen(master, "FILES_DONE", 20, transcript, args.width, args.height),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        turn_evidence = Path(args.evidence_dir) / f"codex-file-op-turn-{int(time.time())}"
        turn_evidence.mkdir(parents=True, exist_ok=True)
        (turn_evidence / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("created row", "createdcreated.txt" in compact))
        checks.append(("updated row", "editupdated.txt" in compact))
        checks.append(("deleted row", "deletedgone.txt" in compact))
        os.write(master, b"/activity\r")
        pump(master, 0.5, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "activity names the creation",
                wait_for_screen(master, "created created.txt", 10, transcript, args.width, args.height),
            )
        )
        activity = screen_text(transcript, args.width, args.height)
        checks.append(("activity names the deletion", "deleted gone.txt" in activity))
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/review\r")
        checks.append(
            (
                "review shows the added file",
                wait_for_screen(master, "created.txt:1 + one", 10, transcript, args.width, args.height),
            )
        )
        review = screen_text(transcript, args.width, args.height)
        (Path(args.evidence_dir) / f"codex-file-op-review-{int(time.time())}").mkdir(
            parents=True, exist_ok=True
        )
        checks.append(("review shows the deleted file", "gone.txt:1 - gone" in review))
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    evidence = Path(args.evidence_dir) / f"codex-file-op-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    screen = screen_text(transcript, args.width, args.height)
    (evidence / "screen.txt").write_text(screen + "\n")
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
