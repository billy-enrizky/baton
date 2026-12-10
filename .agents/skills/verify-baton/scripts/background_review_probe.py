#!/usr/bin/env python3
"""Prove a background worker follow-up is reviewed while another tab is active."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import Screen, binary_identity, pump, read_available, reap, set_size  # noqa: E402

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import time
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


native_id = f"fake-native-{os.getpid()}"
turns = 0
log_path = Path(os.environ["BATON_HOME"]) / "fake-codex.log" if os.environ.get("BATON_HOME") else None
for line in sys.stdin:
    if log_path is not None:
        with log_path.open("a") as log:
            log.write(line)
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
        native_id = frame.get("params", {}).get("threadId", native_id)
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        params = frame.get("params", {})
        native_id = params.get("threadId", native_id)
        cwd = params.get("cwd")
        if cwd:
            os.chdir(cwd)
        turns += 1
        turn_id = f"fake-turn-{turns}"
        reviewer = os.environ.get("BATON_ROLE") == "reviewer"
        text = "APPROVE" if reviewer else "WORKER_DONE"
        if not reviewer:
            Path("worker.txt").write_text(f"turn {turns} pid {os.getpid()} at {time.time_ns()}\n")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": f"fake-message-{turns}",
                "delta": text,
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {"type": "agentMessage", "id": f"fake-message-{turns}", "text": text},
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {"id": turn_id, "status": "completed", "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": text}]},
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def query(db: Path, sql: str, params: tuple = ()) -> list[tuple]:
    connection = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1)
    try:
        return connection.execute(sql, params).fetchall()
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--keep", action="store_true", help="keep the temp home for diagnosis")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-background-review-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"background-review-probe-{int(time.time())}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "roles.json").write_text(
        json.dumps(
            {
                "schema_version": 1,
                "review": True,
                "roles": {
                    role: {"provider": "codex", "model": "fake-model"}
                    for role in ("orchestrator", "planner", "implementor", "reviewer")
                },
            }
        )
        + "\n"
    )
    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    (repo / "README.md").write_text("background review probe\n")
    env_git = os.environ.copy()
    env_git.update(
        {
            "GIT_AUTHOR_NAME": "probe",
            "GIT_AUTHOR_EMAIL": "probe@example.com",
            "GIT_COMMITTER_NAME": "probe",
            "GIT_COMMITTER_EMAIL": "probe@example.com",
        }
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=env_git, check=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single", "-C", str(repo)], os.environ)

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

    def pump_screen(seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.05)

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump_screen(0.05)
            if needle in read_screen():
                marks[key] = time.time()
                return True
        return False

    def wait_db(worker_thread: str, timeout: float) -> bool:
        db = home / "baton.sqlite"
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump_screen(0.1)
            try:
                status = query(
                    db,
                    "SELECT review_status FROM orchestration_tasks WHERE thread_id = ? ORDER BY created_at DESC LIMIT 1",
                    (worker_thread,),
                )
                message = query(
                    db,
                    "SELECT text FROM messages WHERE thread_id = ? AND role = 'orchestration' AND text LIKE 'review | review done%' ORDER BY id DESC LIMIT 1",
                    (worker_thread,),
                )
            except sqlite3.Error:
                time.sleep(0.2)
                continue
            if status and status[0][0] == "approve" and message:
                marks["background_review"] = time.time()
                return True
            time.sleep(0.2)
        return False

    passed = False
    error = None
    summary: dict[str, object] = {}
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("TUI did not show the composer")
        for character in "/orchestrate say ok":
            os.write(master, character.encode())
            pump_screen(0.01)
        os.write(master, b"\r")
        if not wait_for("enter run", args.timeout, "preview"):
            raise RuntimeError("the orchestration preview did not appear")
        os.write(master, b"\r")
        if not wait_for("enter open", args.timeout, "report"):
            raise RuntimeError("the settled orchestration report did not appear")
        os.write(master, b"\x1b")  # close the report, keep the orchestrator tab
        pump_screen(0.3)
        os.write(master, b"\x1b2")  # the worker tab stays open after the run
        if not wait_for("You are a worker in an isolated", args.timeout, "worker"):
            raise RuntimeError("the worker thread did not open")
        worker_thread = query(
            home / "baton.sqlite",
            "SELECT thread_id FROM orchestration_tasks WHERE thread_id IS NOT NULL ORDER BY created_at DESC LIMIT 1",
        )[0][0]
        for character in "say ok again":
            os.write(master, character.encode())
            pump_screen(0.01)
        os.write(master, b"\r")
        pump_screen(0.2)
        os.write(master, b"\x1b1")  # switch back to the orchestrator while the worker runs
        if not wait_for(str(repo), args.timeout, "orchestrator"):
            raise RuntimeError("the orchestrator tab did not become active")
        if not wait_db(worker_thread, args.timeout):
            raise RuntimeError("the background review did not approve the worker")
        (evidence / "orchestrator-screen.txt").write_text(read_screen() + "\n")
        summary = {
            "binary_sha256": binary_identity(binary),
            "worker_thread": worker_thread,
            "report_seen": True,
            "worker_opened": True,
            "orchestrator_active_during_review": True,
            "background_review_approved": True,
            "review_done_message": True,
            "elapsed_s": round(marks["background_review"] - marks["started"], 1),
        }
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        if args.keep:
            (evidence / "home-path.txt").write_text(str(root) + "\n")
        else:
            shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        latest = Path(args.evidence_dir) / "background-review-probe-latest.path"
        latest.write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
