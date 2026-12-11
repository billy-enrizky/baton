#!/usr/bin/env python3
"""Prove a normal message in a new thread starts orchestration without a slash command."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
)

AUTO_PLAN = "auto delegate"
AUTO_WORKER = "auto worker"
AUTO_ANSWER = "AUTO_ANSWER"
PROMPT = "AUTOPLAN: say ok"

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


native_id = f"fake-{os.getpid()}"
turns = 0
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
        turns += 1
        params = frame.get("params", {})
        text = ""
        for item in params.get("input", []):
            if isinstance(item, dict) and item.get("type") == "text":
                text += item.get("text", "")
        if "baton's coordinator" in text:
            reply = json.dumps({
                "summary": "auto delegate",
                "tasks": [{"title": "auto worker", "provider": "codex", "prompt": "say ok"}],
            })
        elif "End with exactly one line that is exactly APPROVE" in text:
            reply = "APPROVE"
        elif "You own the reply to the user" in text:
            reply = "AUTO_ANSWER"
        else:
            reply = "WORKER_DONE"
        turn_id = f"turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": "auto-tool-1",
                    "type": "commandExecution",
                    "command": "echo AUTO_TOOL",
                    "status": "inProgress",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": "auto-message-1",
                "delta": reply,
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": "auto-tool-1",
                    "type": "commandExecution",
                    "command": "echo AUTO_TOOL",
                    "status": "completed",
                    "exitCode": 0,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "auto-message-1", "text": reply}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=90.0)
    parser.add_argument("--max-start-ms", type=int, default=1000)
    parser.add_argument("--max-worker-ms", type=int, default=5000)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-auto-delegate-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"auto-delegate-probe-{int(time.time())}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    (home / "roles.json").write_text(
        json.dumps(
            {
                "roles": {
                    role: {"provider": "codex", "model": "gpt-6.2-sol"}
                    for role in ("orchestrator", "planner", "implementor", "reviewer")
                }
            }
        )
    )
    (repo / "README.md").write_text("auto delegate probe\n")
    env_git = os.environ.copy()
    env_git["GIT_AUTHOR_NAME"] = "probe"
    env_git["GIT_AUTHOR_EMAIL"] = "probe@example.com"
    env_git["GIT_COMMITTER_NAME"] = "probe"
    env_git["GIT_COMMITTER_EMAIL"] = "probe@example.com"
    subprocess.run(["git", "init", "-q"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=env_git, check=True)
    subprocess.run(
        ["git", "config", "core.hooksPath", "/dev/null"],
        cwd=repo,
        env=env_git,
        check=True,
    )
    subprocess.run(
        ["git", "config", "commit.gpgsign", "false"],
        cwd=repo,
        env=env_git,
        check=True,
    )

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "-C", str(repo)],
            os.environ,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
    marks: dict[str, float] = {}

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                marks[key] = time.time()
                return True
            time.sleep(0.002)
        return False

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("the TUI did not show the composer")
        for character in PROMPT:
            os.write(master, character.encode())
            time.sleep(0.002)
        sent = time.time()
        os.write(master, b"\r")
        if not wait_for("Orchestrating", args.max_start_ms / 1000, "orchestrating"):
            raise RuntimeError("a normal message did not start orchestration")
        if not wait_for("coordinator |", args.max_start_ms / 1000, "coordinator"):
            raise RuntimeError("the coordinator row did not appear")
        if not wait_for(f"[1] {AUTO_WORKER}", args.max_worker_ms / 1000, "worker"):
            raise RuntimeError("the automatic worker row did not appear")
        tabs_seen = f"2:{AUTO_WORKER}" in read_screen()
        if not tabs_seen:
            tabs_seen = wait_for(
                f"2:{AUTO_WORKER}", args.max_start_ms / 1000, "worker_tab"
            )
        if not wait_for(AUTO_ANSWER, args.timeout, "answer"):
            raise RuntimeError("the orchestrator answer did not appear")
        (evidence / "screen-report.txt").write_text(read_screen() + "\n")
        summary = {
            "binary_sha256": binary_identity(binary),
            "prompt": PROMPT,
            "orchestrating_ms": int((marks["orchestrating"] - sent) * 1000),
            "coordinator_ms": int((marks["coordinator"] - sent) * 1000),
            "worker_ms": int((marks["worker"] - sent) * 1000),
            "answer_ms": int((marks["answer"] - sent) * 1000),
            "worker_tab_seen": tabs_seen,
            "max_start_ms": args.max_start_ms,
            "max_worker_ms": args.max_worker_ms,
            "screen": "screen-report.txt",
        }
        passed = (
            summary["orchestrating_ms"] <= args.max_start_ms
            and summary["coordinator_ms"] <= args.max_start_ms
            and summary["worker_ms"] <= args.max_worker_ms
            and tabs_seen
        )
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.3)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "auto-delegate-probe-latest.path").write_text(
            str(evidence)
        )
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
