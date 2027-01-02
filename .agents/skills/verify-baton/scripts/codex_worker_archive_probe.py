#!/usr/bin/env python3
"""Prove finished Codex workers archive, restore on follow-up/resume, and re-archive.

Drives the real TUI through a PTY with a scripted Codex app-server and CLI.
The first orchestration worker is named after its task through a short-lived
app server and archives through the Codex CLI, with forced failures proving
the retry schedule does not block the run or the report. A TUI follow-up
restores the archived thread through `thread/unarchive` before `thread/resume`,
completes the turn, and re-archives through the loaded Codex adapter. A
`baton exec -t` follow-up does the same through its own engine adapter without
a CLI archive. `baton resume` restores an archived rollout before launching
the native CLI, and a plain `baton exec` thread is never archived.
"""

from __future__ import annotations

import argparse
import codecs
import fcntl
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
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

FAKE_CODEX = r'''#!/usr/bin/env python3
import fcntl
import json
import os
import sys
import time
import uuid
from pathlib import Path

STATE_PATH = Path(os.environ["BATON_ARCHIVE_PROBE_STATE"])
LOG_PATH = Path(os.environ["BATON_ARCHIVE_PROBE_LOG"])
LOCK_PATH = Path(str(STATE_PATH) + ".lock")
CODEX_HOME = Path(os.environ.get("CODEX_HOME", str(Path.home() / ".codex")))


def paths(thread_id):
    live = (
        CODEX_HOME
        / "sessions"
        / "2027"
        / "01"
        / "02"
        / f"rollout-2027-01-02T00-00-00-{thread_id}.jsonl"
    )
    archived = CODEX_HOME / "archived_sessions" / live.name
    return live, archived


def move(src, dst):
    if src.exists():
        dst.parent.mkdir(parents=True, exist_ok=True)
        src.replace(dst)


def auto_name(prompt):
    text = " ".join(str(prompt).split())
    if len(text) <= 48:
        return text
    return text[:48].rstrip() + "\u2026"


def with_state(fn):
    with LOCK_PATH.open("a+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            state = (
                json.loads(STATE_PATH.read_text())
                if STATE_PATH.exists()
                else {"threads": {}, "next_seq": 0, "archive_fail_remaining": 0}
            )
            result = fn(state)
            STATE_PATH.write_text(json.dumps(state))
            return result
        finally:
            fcntl.flock(lock, fcntl.LOCK_UN)


def record(state, kind, action, thread=None, ok=True, detail=None):
    state["next_seq"] = int(state.get("next_seq", 0)) + 1
    entry = {
        "seq": state["next_seq"],
        "kind": kind,
        "action": action,
        "thread": thread,
        "ok": ok,
        "pid": os.getpid(),
        "time": round(time.time(), 3),
    }
    if detail:
        entry["detail"] = detail
    with LOG_PATH.open("a") as log:
        log.write(json.dumps(entry, separators=(",", ":")) + "\n")


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def archived_state(thread_id):
    return with_state(
        lambda state: bool(state.get("threads", {}).get(thread_id, {}).get("archived"))
    )


def run_rpc():
    for line in sys.stdin:
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = frame.get("method") or ""
        request_id = frame.get("id")
        params = frame.get("params") or {}
        thread_id = params.get("threadId")
        if method == "initialize":
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "thread/start":
            native = str(uuid.uuid4())
            live, _archived = paths(native)

            def start(state):
                live.parent.mkdir(parents=True, exist_ok=True)
                live.write_text(json.dumps({"id": native}) + "\n")
                state.setdefault("threads", {})[native] = {
                    "archived": False,
                    "rollout": str(live),
                }
                record(state, "rpc", "thread/start", native, ok=True)

            with_state(start)
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"thread": {"id": native, "path": str(live)}},
                }
            )
        elif method == "thread/resume":
            archived = archived_state(thread_id)

            def resume(state):
                record(
                    state,
                    "rpc",
                    "thread/resume",
                    thread_id,
                    ok=not archived,
                    detail="archived" if archived else None,
                )

            with_state(resume)
            if archived:
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {
                            "code": -32600,
                            "message": (
                                f"session {thread_id} is archived. "
                                f"Run `codex unarchive {thread_id}` to unarchive it first."
                            ),
                        },
                    }
                )
            else:
                send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "thread/unarchive":
            def unarchive(state):
                entry = state.setdefault("threads", {}).setdefault(
                    thread_id, {"archived": True}
                )
                was = bool(entry.get("archived"))
                if was:
                    live, archived = paths(thread_id)
                    move(archived, live)
                    entry["archived"] = False
                record(
                    state,
                    "rpc",
                    "thread/unarchive",
                    thread_id,
                    ok=was,
                    detail=None if was else "not archived",
                )
                return was

            restored = with_state(unarchive)
            if restored:
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "result": {"thread": {"id": thread_id}},
                    }
                )
            else:
                send(
                    {
                        "jsonrpc": "2.0",
                        "id": request_id,
                        "error": {
                            "code": -32600,
                            "message": f"no archived rollout found for {thread_id}",
                        },
                    }
                )
        elif method == "thread/read":
            entry = with_state(
                lambda state: dict(state.get("threads", {}).get(thread_id, {}))
            )
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {
                        "thread": {
                            "id": thread_id,
                            "name": entry.get("name"),
                            "preview": entry.get("preview", ""),
                        }
                    },
                }
            )
        elif method == "thread/name/set":
            name = str(params.get("name") or "")

            def set_name(state):
                entry = state.setdefault("threads", {}).setdefault(
                    thread_id, {"archived": False}
                )
                entry["name"] = name
                record(state, "rpc", "thread/name/set", thread_id, ok=True, detail=name)

            with_state(set_name)
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "thread/archive":
            def archive(state):
                entry = state.setdefault("threads", {}).setdefault(
                    thread_id, {"archived": False}
                )
                live, archived = paths(thread_id)
                move(live, archived)
                entry["archived"] = True
                record(state, "rpc", "thread/archive", thread_id, ok=True)

            with_state(archive)
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        elif method == "turn/start":
            items = params.get("input") or []
            prompt = "\n".join(
                str(item.get("text", "")) for item in items if isinstance(item, dict)
            )
            lower = prompt.lower()
            if "end with exactly one line" in lower:
                reply = "APPROVE"
            elif "follow up" in lower:
                reply = "FOLLOWUP_DONE"
            else:
                reply = "WORKER_DONE"
            turn_id = f"fake-turn-{os.getpid()}"

            def turn(state):
                entry = state.setdefault("threads", {}).setdefault(
                    thread_id, {"archived": False}
                )
                if not entry.get("preview"):
                    entry["preview"] = " ".join(prompt.split())
                if not entry.get("name"):
                    entry["name"] = auto_name(prompt)
                record(state, "rpc", "turn/start", thread_id, ok=True, detail=reply)

            with_state(turn)
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"turn": {"id": turn_id, "status": "inProgress"}},
                }
            )
            send(
                {
                    "jsonrpc": "2.0",
                    "method": "item/agentMessage/delta",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "itemId": f"fake-message-{os.getpid()}",
                        "delta": reply,
                    },
                }
            )
            send(
                {
                    "jsonrpc": "2.0",
                    "method": "item/completed",
                    "params": {
                        "threadId": thread_id,
                        "turnId": turn_id,
                        "item": {
                            "type": "agentMessage",
                            "id": f"fake-message-{os.getpid()}",
                            "text": reply,
                        },
                    },
                }
            )
            send(
                {
                    "jsonrpc": "2.0",
                    "method": "turn/completed",
                    "params": {
                        "threadId": thread_id,
                        "turn": {
                            "id": turn_id,
                            "status": "completed",
                            "items": [
                                {
                                    "type": "agentMessage",
                                    "id": f"fake-message-{os.getpid()}",
                                    "text": reply,
                                }
                            ],
                        },
                    },
                }
            )
        elif method == "model/list":
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": {"data": [], "nextCursor": None},
                }
            )
        elif request_id is not None:
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})


def run_cli(argv):
    action = None
    for candidate in ("archive", "unarchive", "resume", "fork"):
        if candidate in argv:
            action = candidate
            break
    if action is None:
        print("codex 0.0.0")
        return 0
    thread_id = None
    if action in ("archive", "unarchive"):
        index = argv.index(action)
        thread_id = argv[index + 1] if index + 1 < len(argv) else None
    else:
        for value in argv:
            try:
                if str(uuid.UUID(value)) == value:
                    thread_id = value
                    break
            except ValueError:
                continue
    if action == "archive":
        def archive(state):
            remaining = int(state.get("archive_fail_remaining", 0))
            if remaining > 0:
                state["archive_fail_remaining"] = remaining - 1
                record(
                    state,
                    "cli",
                    "archive",
                    thread_id,
                    ok=False,
                    detail="forced failure",
                )
                return False
            entry = state.setdefault("threads", {}).setdefault(
                thread_id, {"archived": False}
            )
            live, archived = paths(thread_id)
            move(live, archived)
            entry["archived"] = True
            record(state, "cli", "archive", thread_id, ok=True)
            return True

        return 0 if with_state(archive) else 1
    if action == "unarchive":
        def unarchive(state):
            entry = state.setdefault("threads", {}).setdefault(
                thread_id, {"archived": False}
            )
            was = bool(entry.get("archived"))
            if was:
                live, archived = paths(thread_id)
                move(archived, live)
                entry["archived"] = False
            record(state, "cli", "unarchive", thread_id, ok=was)
            return was

        return 0 if with_state(unarchive) else 1
    archived = archived_state(thread_id)
    with_state(
        lambda state: record(
            state,
            "cli",
            action,
            thread_id,
            ok=not archived,
            detail="archived" if archived else None,
        )
    )
    return 1 if archived else 0


if "app-server" in sys.argv:
    run_rpc()
else:
    sys.exit(run_cli(sys.argv[1:]))
'''


def query(db: Path, sql: str, params: tuple = ()) -> list[tuple]:
    connection = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1)
    try:
        return connection.execute(sql, params).fetchall()
    finally:
        connection.close()


class SharedState:
    def __init__(self, state_path: Path, log_path: Path) -> None:
        self.state_path = state_path
        self.log_path = log_path
        self.lock_path = Path(str(state_path) + ".lock")
        self.state_path.write_text(
            json.dumps({"threads": {}, "next_seq": 0, "archive_fail_remaining": 2})
        )

    def state(self) -> dict:
        with self.lock_path.open("a+") as lock:
            fcntl.flock(lock, fcntl.LOCK_SH)
            try:
                if not self.state_path.exists():
                    return {"threads": {}, "next_seq": 0, "archive_fail_remaining": 0}
                return json.loads(self.state_path.read_text())
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)

    def log(self) -> list[dict]:
        if not self.log_path.exists():
            return []
        entries: list[dict] = []
        for line in self.log_path.read_text().splitlines():
            try:
                entries.append(json.loads(line))
            except json.JSONDecodeError:
                continue
        return entries

    def archived(self, native_id: str) -> bool:
        return bool(self.state().get("threads", {}).get(native_id, {}).get("archived"))

    def attempts(self, action: str, native_id: str) -> list[dict]:
        return [
            entry
            for entry in self.log()
            if entry.get("action") == action and entry.get("thread") == native_id
        ]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=90.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-codex-worker-archive-"))
    home = root / "home"
    repo = root / "repo"
    codex_home = root / "codex-home"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"codex-worker-archive-probe-{unique_suffix()}"
    for directory in (home, repo, codex_home, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "roles.json").write_text(
        json.dumps(
            {
                "schema_version": 1,
                "review": False,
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

    git_env = os.environ.copy()
    git_env.update(
        {
            "GIT_AUTHOR_NAME": "probe",
            "GIT_AUTHOR_EMAIL": "probe@example.com",
            "GIT_COMMITTER_NAME": "probe",
            "GIT_COMMITTER_EMAIL": "probe@example.com",
        }
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, env=git_env, check=True)
    (repo / "README.md").write_text("codex worker archive probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=git_env, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=git_env, check=True)
    plan = home / "plan.json"
    plan.write_text(
        json.dumps(
            {
                "summary": "archive probe",
                "tasks": [
                    {
                        "id": "archive-probe",
                        "title": "archive probe",
                        "provider": "codex",
                        "model": "fake-model",
                        "prompt": "reply with WORKER_DONE",
                    }
                ],
            }
        )
    )
    state_path = root / "fake-state.json"
    log_path = root / "fake-log.jsonl"
    shared = SharedState(state_path, log_path)
    env = os.environ.copy()
    env.update(
        {
            "BATON_HOME": str(home),
            "CODEX_HOME": str(codex_home),
            "BATON_ARCHIVE_PROBE_STATE": str(state_path),
            "BATON_ARCHIVE_PROBE_LOG": str(log_path),
            "BATON_TEST_NO_AUTO_IMPORT": "1",
            "TERM": "xterm-256color",
            "NO_COLOR": "1",
            "VISUAL": "/bin/true",
            "EDITOR": "/bin/true",
            "PATH": f"{fake_bin}{os.pathsep}{env.get('PATH', '')}",
        }
    )
    env.update(
        {
            "GIT_AUTHOR_NAME": "probe",
            "GIT_AUTHOR_EMAIL": "probe@example.com",
            "GIT_COMMITTER_NAME": "probe",
            "GIT_COMMITTER_EMAIL": "probe@example.com",
        }
    )

    checks: dict[str, bool] = {}
    values: dict[str, object] = {}
    db = home / "baton.sqlite"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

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
            time.sleep(0.02)

    def wait_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump_screen(0.05)
            if needle in read_screen():
                return True
        return False

    def close_report() -> bool:
        for _ in range(4):
            text = read_screen()
            if "Ask anything" in text and "esc closes" not in text:
                return True
            os.write(master, b"\x1b")
            pump_screen(0.3)
        text = read_screen()
        return "Ask anything" in text and "esc closes" not in text

    worker_thread = ""
    native_id = ""
    exit_code: int | None = None
    try:
        if not wait_screen("Ask anything", 25.0):
            raise RuntimeError("TUI did not show the composer")
        command = f"/orchestrate --plan-file {plan} archive probe"
        for character in command:
            os.write(master, character.encode())
            pump_screen(0.005)
        os.write(master, b"\r")
        if not wait_screen("Orchestrating", 15.0):
            raise RuntimeError("the orchestration did not start")

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump_screen(0.1)
            try:
                rows = query(
                    db,
                    "SELECT thread_id, status FROM orchestration_tasks "
                    "WHERE thread_id IS NOT NULL ORDER BY created_at DESC LIMIT 1",
                )
            except sqlite3.Error:
                rows = []
            if rows:
                worker_thread = rows[0][0]
                values["task_status"] = rows[0][1]
                break
        if not worker_thread:
            raise RuntimeError("the orchestration task row was not recorded")

        deadline = time.time() + 10
        while time.time() < deadline:
            rows = query(
                db,
                "SELECT native_session_id FROM provider_sessions "
                "WHERE thread_id = ? AND provider = 'codex'",
                (worker_thread,),
            )
            if rows:
                native_id = rows[0][0]
                break
            pump_screen(0.1)
        if not native_id:
            raise RuntimeError("the worker provider session was not recorded")

        settled_before_archive = False
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump_screen(0.1)
            state = shared.state()
            attempts = shared.attempts("archive", native_id)
            if not state.get("threads", {}).get(native_id, {}).get("archived"):
                try:
                    run_status = query(
                        db,
                        "SELECT status FROM orchestration_runs ORDER BY rowid DESC LIMIT 1",
                    )
                except sqlite3.Error:
                    run_status = []
                if (
                    attempts
                    and not attempts[0].get("ok")
                    and run_status
                    and run_status[0][0] == "completed"
                ):
                    settled_before_archive = True
            if state.get("threads", {}).get(native_id, {}).get("archived") and len(attempts) >= 3:
                break
        archive_attempts = shared.attempts("archive", native_id)
        checks["initial_archive_marks_archived"] = shared.archived(native_id)
        checks["initial_archive_retries_twice"] = (
            len(archive_attempts) >= 3
            and [entry.get("ok") for entry in archive_attempts[:3]] == [False, False, True]
        )
        checks["run_settled_before_archive_retry"] = settled_before_archive
        name_sets = [
            entry
            for entry in shared.log()
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/name/set"
            and entry.get("thread") == native_id
        ]
        initial_name = (
            shared.state().get("threads", {}).get(native_id, {}).get("name")
        )
        checks["initial_worker_named_after_task"] = (
            initial_name == "archive probe"
            and bool(name_sets)
            and name_sets[0].get("detail") == "archive probe"
            and bool(archive_attempts)
            and name_sets[0]["seq"] < archive_attempts[0]["seq"]
        )
        live_rollout = (
            codex_home
            / "sessions"
            / "2027"
            / "01"
            / "02"
            / f"rollout-2027-01-02T00-00-00-{native_id}.jsonl"
        )
        archived_rollout = (
            codex_home
            / "archived_sessions"
            / f"rollout-2027-01-02T00-00-00-{native_id}.jsonl"
        )
        checks["initial_rollout_moved_to_archive"] = (
            archived_rollout.is_file() and not live_rollout.exists()
        )
        checks["report_visible_after_archive"] = wait_screen("esc closes", 15.0)
        (evidence / "screen-initial.txt").write_text(read_screen() + "\n")
        if not close_report():
            raise RuntimeError("the settled report did not close")
        os.write(master, b"\x1b2")
        if not wait_screen("You are a worker in an isolated", 20.0):
            raise RuntimeError("the worker tab did not open")
        (evidence / "screen-worker.txt").write_text(read_screen() + "\n")

        followup_from = len(shared.log())
        for character in "say follow up now":
            os.write(master, character.encode())
            pump_screen(0.005)
        os.write(master, b"\r")
        if not wait_screen("FOLLOWUP_DONE", args.timeout):
            raise RuntimeError("the worker follow-up reply never appeared")

        deadline = time.time() + 20
        while time.time() < deadline:
            entries = shared.log()[followup_from:]
            archived_now = shared.archived(native_id)
            if archived_now and any(
                entry.get("kind") == "rpc" and entry.get("action") == "thread/archive"
                for entry in entries
            ):
                break
            pump_screen(0.1)
        entries = shared.log()[followup_from:]
        resumes = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/resume"
            and entry.get("thread") == native_id
        ]
        unarchives = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/unarchive"
            and entry.get("thread") == native_id
        ]
        turns = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "turn/start"
            and entry.get("thread") == native_id
        ]
        archives = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/archive"
            and entry.get("thread") == native_id
        ]
        checks["followup_restores_before_resume"] = (
            len(resumes) >= 2
            and resumes[0].get("ok") is False
            and len(unarchives) >= 1
            and unarchives[0].get("ok") is True
            and resumes[0]["seq"] < unarchives[0]["seq"] < resumes[1]["seq"]
            and resumes[1].get("ok") is True
        )
        checks["followup_turn_completed"] = bool(turns) and turns[0].get("ok") is True
        checks["followup_rearchives_through_adapter"] = (
            bool(archives)
            and archives[0].get("ok") is True
            and bool(turns)
            and turns[0]["seq"] < archives[0]["seq"]
            and shared.archived(native_id)
        )
        checks["followup_rollout_archived_again"] = (
            archived_rollout.is_file() and not live_rollout.exists()
        )
        (evidence / "screen-followup.txt").write_text(read_screen() + "\n")

        os.write(master, b"/quit\r")
        pump_screen(0.5)
        exit_code = reap(pid, 10)
        checks["tui_exit_clean"] = exit_code == 0

        exec_followup_from = len(shared.log())
        exec_followup = subprocess.run(
            [
                str(binary),
                "-C",
                str(repo),
                "-t",
                worker_thread,
                "-p",
                "codex",
                "exec",
                "--no-review",
                "say follow up now",
            ],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        values["exec_followup_exit"] = exec_followup.returncode
        values["exec_followup_stdout"] = exec_followup.stdout
        values["exec_followup_stderr"] = exec_followup.stderr
        entries = shared.log()[exec_followup_from:]
        exec_resumes = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/resume"
            and entry.get("thread") == native_id
        ]
        exec_unarchives = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/unarchive"
            and entry.get("thread") == native_id
        ]
        exec_turns = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "turn/start"
            and entry.get("thread") == native_id
        ]
        exec_archives = [
            entry
            for entry in entries
            if entry.get("kind") == "rpc"
            and entry.get("action") == "thread/archive"
            and entry.get("thread") == native_id
        ]
        exec_cli_archives = [
            entry
            for entry in entries
            if entry.get("kind") == "cli" and entry.get("action") == "archive"
        ]
        checks["exec_followup_exit_zero"] = (
            exec_followup.returncode == 0 and "FOLLOWUP_DONE" in exec_followup.stdout
        )
        checks["exec_followup_restores_before_resume"] = (
            len(exec_resumes) >= 2
            and exec_resumes[0].get("ok") is False
            and len(exec_unarchives) >= 1
            and exec_unarchives[0].get("ok") is True
            and exec_resumes[0]["seq"]
            < exec_unarchives[0]["seq"]
            < exec_resumes[1]["seq"]
            and exec_resumes[1].get("ok") is True
        )
        checks["exec_followup_rearchives_through_adapter"] = (
            bool(exec_turns)
            and exec_turns[0].get("ok") is True
            and bool(exec_archives)
            and exec_archives[0].get("ok") is True
            and exec_turns[0]["seq"] < exec_archives[0]["seq"]
            and not exec_cli_archives
            and shared.archived(native_id)
        )
        checks["exec_followup_rollout_archived_again"] = (
            archived_rollout.is_file() and not live_rollout.exists()
        )

        resume = subprocess.run(
            [str(binary), "-C", str(repo), "-t", worker_thread, "resume"],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        values["resume_exit"] = resume.returncode
        values["resume_stdout"] = resume.stdout
        values["resume_stderr"] = resume.stderr
        resume_log = shared.log()
        unarchive_positions = [
            index
            for index, entry in enumerate(resume_log)
            if entry.get("kind") == "cli"
            and entry.get("action") == "unarchive"
            and entry.get("thread") == native_id
            and entry.get("ok")
        ]
        resume_positions = [
            index
            for index, entry in enumerate(resume_log)
            if entry.get("kind") == "cli"
            and entry.get("action") == "resume"
            and entry.get("thread") == native_id
            and entry.get("ok")
        ]
        checks["resume_exit_zero"] = resume.returncode == 0
        checks["resume_restores_before_native_open"] = (
            bool(unarchive_positions)
            and bool(resume_positions)
            and unarchive_positions[-1] < resume_positions[-1]
            and not shared.archived(native_id)
        )
        checks["resume_rollout_live_again"] = (
            live_rollout.is_file() and not archived_rollout.exists()
        )

        before_threads = set(shared.state().get("threads", {}))
        plain = subprocess.run(
            [
                str(binary),
                "-C",
                str(repo),
                "-p",
                "codex",
                "exec",
                "--no-review",
                "plain prompt",
            ],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        values["plain_exit"] = plain.returncode
        values["plain_stdout"] = plain.stdout
        values["plain_stderr"] = plain.stderr
        after_state = shared.state()
        new_threads = sorted(set(after_state.get("threads", {})) - before_threads)
        values["plain_threads"] = new_threads
        plain_log = shared.log()
        checks["plain_exec_exit_zero"] = (
            plain.returncode == 0 and "WORKER_DONE" in plain.stdout
        )
        checks["plain_exec_never_archives"] = bool(new_threads) and all(
            not after_state["threads"][thread_id].get("archived")
            and not any(
                entry.get("thread") == thread_id
                and entry.get("action") in ("archive", "unarchive")
                for entry in plain_log
            )
            for thread_id in new_threads
        )
        values["checks"] = checks
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        values["error"] = str(error)
    finally:
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        try:
            os.close(master)
        except OSError:
            pass
        if exit_code is None:
            try:
                exit_code = reap(pid, 5)
            except Exception:  # noqa: BLE001 - best-effort cleanup
                pass
        values["tui_exit_code"] = exit_code
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        failure_screen = Screen(args.width, args.height)
        failure_screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen.txt").write_text("\n".join(failure_screen.lines()) + "\n")
        shutil.copyfile(state_path, evidence / "fake-state.json")
        if log_path.exists():
            shutil.copyfile(log_path, evidence / "fake-log.jsonl")
        summary = {
            "passed": bool(checks) and all(checks.values()) and "error" not in values,
            "binary": binary_identity(binary),
            "worker_thread": worker_thread,
            "native_session_id": native_id,
            "checks": checks,
            "values": values,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "codex-worker-archive-probe-latest.path").write_text(
            str(evidence)
        )
        shutil.rmtree(root, ignore_errors=True)

    result = {
        "passed": bool(checks) and all(checks.values()) and "error" not in values,
        "binary": binary_identity(binary),
        "worker_thread": worker_thread,
        "native_session_id": native_id,
        "checks": checks,
        "values": values,
        "evidence": str(evidence),
    }
    print(json.dumps(result, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
