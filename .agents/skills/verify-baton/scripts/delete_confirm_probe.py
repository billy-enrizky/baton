#!/usr/bin/env python3
"""Prove /delete asks first and stops a running turn before removing a session.

The fake Codex app server completes the first turn and holds the second open
until `turn/interrupt`. The probe lists the `/delete` completion choices during
the live turn, proves a shell running on the session blocks the delete from
another tab, closes that draft tab, opens the confirmation, proves the default
No and a typed `y` leave the turn untouched, then confirms: one
`turn/interrupt` is sent, the row
survives until the interrupted `turn/completed` settles, and the delete then
removes the thread rows, writes the `thread.delete` audit row, and starts a new
draft. An idle thread is deleted by id prefix, a fresh draft refuses bare
`/delete`, and an imported Codex session stays deleted across a restart.
"""

from __future__ import annotations

import argparse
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
import json
import os
import select
import sys
from pathlib import Path

log = Path(os.environ["BATON_DELETE_LOG"])
control = Path(os.environ["BATON_DELETE_CONTROL"])


def record(value):
    with log.open("a") as handle:
        handle.write(json.dumps(value) + "\n")


if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    print(json.dumps(value), flush=True)


native_thread = "native-t1"
turns = 0
active_turn = None
interrupted_turn = None


def release_interrupt():
    global interrupted_turn
    if interrupted_turn is None or not (control / "interrupt.release").exists():
        return
    send({
        "jsonrpc": "2.0",
        "method": "turn/completed",
        "params": {
            "threadId": native_thread,
            "turn": {
                "id": interrupted_turn,
                "status": "interrupted",
                "error": {"message": "interrupted by user"},
            },
        },
    })
    interrupted_turn = None


def handle(frame):
    global turns, active_turn, interrupted_turn
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method is not None:
        record({"method": method, "params": params})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_thread, "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        active_turn = "turn-" + str(turns)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": active_turn, "status": "inProgress"}}})
        if turns == 1:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": native_thread,
                    "turnId": active_turn,
                    "itemId": "m-first",
                    "delta": "**FIRST_DELETE_PROBE**",
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": native_thread,
                    "turn": {
                        "id": active_turn,
                        "status": "completed",
                        "items": [
                            {"type": "agentMessage", "id": "m-first", "text": "**FIRST_DELETE_PROBE**"}
                        ],
                    },
                },
            })
            (control / "turn-1.done").write_text(active_turn)
        else:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": native_thread,
                    "turnId": active_turn,
                    "itemId": "m-live",
                    "delta": "**LIVE_DELETE_PROBE**",
                },
            })
            (control / "turn-2.ready").write_text(active_turn)
    elif method == "turn/interrupt":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        interrupted_turn = active_turn
        (control / "interrupt.received").write_text(active_turn or "")
        release_interrupt()
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})


buffer = b""
while True:
    readable, _, _ = select.select([sys.stdin.fileno()], [], [], 0.05)
    if not readable:
        release_interrupt()
        continue
    chunk = os.read(sys.stdin.fileno(), 65536)
    if not chunk:
        break
    buffer += chunk
    while b"\n" in buffer:
        line, buffer = buffer.split(b"\n", 1)
        if not line.strip():
            continue
        try:
            frame = json.loads(line.decode("utf-8"))
        except (json.JSONDecodeError, UnicodeDecodeError):
            continue
        handle(frame)
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_screen_all(master, needles, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        text = screen_text(transcript, width, height)
        if all(needle in text for needle in needles):
            return True
        time.sleep(0.05)
    return False


def wait_for_file(path: Path, timeout: float, master, transcript) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if path.is_file():
            return True
        time.sleep(0.05)
    return False


def read_calls(log: Path) -> list[dict]:
    if not log.exists():
        return []
    calls = []
    for line in log.read_text().splitlines():
        if not line.strip():
            continue
        try:
            calls.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return calls


def method_count(log: Path, method: str) -> int:
    return sum(1 for call in read_calls(log) if call.get("method") == method)


def thread_titles(home: Path) -> dict[str, str]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return {row[0]: row[1] for row in conn.execute("SELECT id, title FROM threads")}
    finally:
        conn.close()


def thread_exists(home: Path, thread_id: str) -> bool:
    return thread_id in thread_titles(home)


def thread_rows(home: Path) -> list[tuple[str, str]]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return list(conn.execute("SELECT id, title FROM threads"))
    finally:
        conn.close()


def tombstone_rows(home: Path) -> list[tuple[str, str]]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return list(
            conn.execute("SELECT provider, native_session_id FROM deleted_native_sessions")
        )
    finally:
        conn.close()


def wait_for_thread_title(
    home: Path, needle: str, timeout: float, master, transcript: bytearray
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        for thread_id, title in thread_rows(home):
            if needle in title:
                return thread_id
        time.sleep(0.05)
    return None


def owned_row_counts(home: Path, thread_id: str) -> dict[str, int]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        counts = {}
        for table in ("turns", "messages", "provider_sessions", "side_chats"):
            counts[table] = conn.execute(
                f"SELECT COUNT(*) FROM {table} WHERE thread_id = ?", (thread_id,)
            ).fetchone()[0]
        return counts
    finally:
        conn.close()


def delete_audit_rows(home: Path) -> list[tuple]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return list(
            conn.execute(
                "SELECT actor, scope, result, thread_id, target FROM audit_events "
                "WHERE action = 'thread.delete' ORDER BY id"
            )
        )
    finally:
        conn.close()


def seed_thread(binary: str, env: dict[str, str], cwd: Path, home: Path, title: str) -> str:
    created = subprocess.run(
        [binary, "-C", str(cwd), "new", title],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    if "created thread" not in created.stdout:
        raise RuntimeError(f"baton new did not create {title!r}: {created.stdout!r}")
    titles = thread_titles(home)
    matches = [thread_id for thread_id, value in titles.items() if value == title]
    if len(matches) != 1:
        raise RuntimeError(f"expected one {title!r} row, found {matches}")
    return matches[0]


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

    root = Path(tempfile.mkdtemp(prefix="baton-delete-confirm-"))
    home, fake_home, repo, bin_dir, control = (
        root / "home",
        root / "fake-home",
        root / "repo",
        root / "bin",
        root / "control",
    )
    for directory in (home, fake_home, repo, bin_dir, control):
        directory.mkdir()
    log = root / "codex.log"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec "
        + shlex.quote(sys.executable)
        + " "
        + shlex.quote(str(agent))
        + ' "$@"\n'
    )
    codex.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    git_env = dict(os.environ)
    git_env["GIT_CONFIG_NOSYSTEM"] = "1"
    git_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    git_env["HOME"] = str(fake_home)
    (root / "gitconfig").write_text("")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, env=git_env, check=True, capture_output=True)

    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(fake_home),
            "BATON_HOME": str(home),
            "BATON_TEST_NO_AUTO_IMPORT": "1",
            "CLAUDE_CONFIG_DIR": str(fake_home / ".claude"),
            "CODEX_HOME": str(fake_home / ".codex"),
            "GEMINI_HOME": str(fake_home / ".gemini"),
            "CURSOR_HOME": str(fake_home / ".cursor"),
            "GROK_HOME": str(fake_home / ".grok"),
            "XDG_CONFIG_HOME": str(fake_home / ".config"),
            "TERM": "xterm-256color",
            "NO_COLOR": "1",
            "PATH": f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
            "BATON_DELETE_LOG": str(log),
            "BATON_DELETE_CONTROL": str(control),
            "BATON_KEYCHAIN_COMMAND": str(root / "absent-keychain"),
            "BATON_KEEP_AWAKE_COMMAND": "",
        }
    )
    victim_id = seed_thread(str(binary), env, repo, home, "running victim")
    idle_id = seed_thread(str(binary), env, repo, home, "idle victim")
    victim_prefix = victim_id[:8]
    idle_prefix = idle_id[:8]

    evidence = Path(args.evidence_dir) / f"delete-confirm-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary), "-t", victim_id], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 0.5, transcript)

        for character in "first prompt":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "the first turn completes so the thread is persisted",
                wait_for_screen(
                    master,
                    "FIRST_DELETE_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and wait_for_file(control / "turn-1.done", args.timeout, master, transcript),
            )
        )
        pump(master, 0.3, transcript)

        for character in "!while [ ! -f stop-shell ]; do sleep 0.05; done":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "a shell command starts on the victim session",
                wait_for_screen(
                    master,
                    "terminal command running in this thread",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        for character in "/new":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "a new tab switches away from the shell owner",
                wait_for_screen(
                    master,
                    "new thread, unsaved until you send a message",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        for character in f"/delete {victim_prefix}":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "an inactive target with a running shell refuses the delete",
                wait_for_screen(
                    master,
                    "wait for the running shell command before deleting running victim",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and "Delete this session?"
                not in screen_text(transcript, args.width, args.height)
                and thread_exists(home, victim_id),
            )
        )
        (repo / "stop-shell").write_text("go")
        checks.append(
            (
                "the shell result lands on the original thread",
                wait_for_screen(
                    master,
                    "terminal finished",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        for character in "/tab close":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "closing the draft tab returns to the victim session",
                wait_for_screen_all(
                    master,
                    ["closed New thread", "FIRST_DELETE_PROBE"],
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.2, transcript)

        for character in "second prompt":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "the second turn streams a live marker",
                wait_for_screen(
                    master,
                    "LIVE_DELETE_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "the fake provider holds the second turn open",
                wait_for_file(control / "turn-2.ready", args.timeout, master, transcript),
            )
        )
        pump(master, 0.2, transcript)

        os.write(master, b"/delete ")
        completion = wait_for_screen(
            master, "/delete this", args.timeout, transcript, args.width, args.height
        )
        completion_text = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "/delete offers this and the session completions",
                completion
                and "delete this session" in completion_text
                and f"/delete {victim_prefix}" in completion_text
                and "delete running victim" in completion_text
                and f"/delete {idle_prefix}" in completion_text
                and "delete idle victim" in completion_text
                and "tab/enter complete" in completion_text,
            )
        )
        (evidence / "completion-screen.txt").write_text(completion_text + "\n")
        if not completion:
            raise RuntimeError("the /delete completion rows did not appear")

        os.write(master, b"\r")
        checks.append(
            (
                "/delete opens the confirmation during a running turn",
                wait_for_screen(
                    master,
                    "Delete this session?",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        dialog = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the running warning and default No are shown",
                "Stops the current turn and deletes this session, subagents and saved side chats. Cannot be undone."
                in dialog
                and f"running victim ({victim_prefix})" in dialog
                and "❯ No, keep this session" in dialog
                and "Yes, delete this session" in dialog
                and "↑↓ select, enter confirm, esc cancel" in dialog,
            )
        )
        (evidence / "running-confirm.txt").write_text(dialog + "\n")

        os.write(master, b"y")
        pump(master, 0.3, transcript)
        after_y = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "typed y does not bypass the highlighted No",
                "Delete this session?" in after_y
                and "❯ No, keep this session" in after_y
                and method_count(log, "turn/interrupt") == 0,
            )
        )

        os.write(master, b"\r")
        checks.append(
            (
                "choosing No keeps the session",
                wait_for_screen(
                    master,
                    "running victim kept",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        after_cancel = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "No sends no interrupt and leaves the live turn running",
                thread_exists(home, victim_id)
                and method_count(log, "turn/interrupt") == 0
                and "LIVE_DELETE_PROBE" in after_cancel
                and "Delete this session?" not in after_cancel,
            )
        )
        (evidence / "after-cancel.txt").write_text(after_cancel + "\n")

        for character in "/delete":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "Delete this session?", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the delete confirmation did not reopen")
        os.write(master, b"\x1b[B")
        checks.append(
            (
                "Down moves the cursor to Yes",
                wait_for_screen(
                    master,
                    "❯ Yes, delete this session",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "confirming announces the turn stop",
                wait_for_screen(
                    master,
                    "stopping the turn before deleting running victim",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "the provider receives one turn/interrupt",
                wait_for_file(control / "interrupt.received", args.timeout, master, transcript)
                and method_count(log, "turn/interrupt") == 1,
            )
        )
        checks.append(
            (
                "the row survives until the turn settles",
                thread_exists(home, victim_id),
            )
        )
        (evidence / "pending-delete.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        for character in "/delete":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "a second delete waits for the pending one",
                wait_for_screen(
                    master,
                    "a delete is already waiting for a turn to stop",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and method_count(log, "turn/interrupt") == 1
                and thread_exists(home, victim_id),
            )
        )

        (control / "interrupt.release").write_text("go")
        checks.append(
            (
                "the settled delete starts a fresh draft",
                wait_for_screen(
                    master,
                    "deleted running victim. Started a new thread.",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        after_delete = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the deleted session rows are gone",
                not thread_exists(home, victim_id)
                and all(count == 0 for count in owned_row_counts(home, victim_id).values()),
            )
        )
        audit = delete_audit_rows(home)
        checks.append(
            (
                "the thread.delete audit row is written",
                len(audit) == 1
                and audit[0] == ("tui", "operate", "ok", victim_id, victim_id),
            )
        )
        checks.append(("the fresh draft is the active thread", "New thread" in after_delete))
        (evidence / "after-delete.txt").write_text(after_delete + "\n")

        for character in f"/delete {idle_prefix}":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "Delete this session?", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the idle delete confirmation did not open")
        idle_dialog = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the idle warning omits the running-turn sentence",
                "Also deletes subagents and saved side chats. Cannot be undone." in idle_dialog
                and f"idle victim ({idle_prefix})" in idle_dialog
                and "Stops the current turn" not in idle_dialog
                and "❯ No, keep this session" in idle_dialog
                and "deleted idle victim" not in idle_dialog,
            )
        )
        (evidence / "idle-confirm.txt").write_text(idle_dialog + "\n")
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "an idle thread deletes by id prefix",
                wait_for_screen(
                    master,
                    "deleted idle victim",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "the idle delete leaves no rows and records its audit row",
                not thread_exists(home, idle_id)
                and thread_titles(home) == {}
                and delete_audit_rows(home)
                == [
                    ("tui", "operate", "ok", victim_id, victim_id),
                    ("tui", "operate", "ok", idle_id, idle_id),
                ],
            )
        )
        (evidence / "after-idle-delete.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        for character in "/delete":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "a fresh draft refuses bare /delete",
                wait_for_screen(
                    master,
                    "send a message before deleting this thread",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        (evidence / "draft-refusal.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.3, transcript)
        exit_code = reap(pid, 10)

        sessions_dir = fake_home / ".codex" / "sessions" / "2026" / "12" / "25"
        sessions_dir.mkdir(parents=True)
        native_id = "019a0000-0000-7000-8000-000000000777"
        rollout = sessions_dir / f"rollout-2026-12-25T10-00-00-{native_id}.jsonl"
        rollout.write_text(
            json.dumps(
                {"type": "session_meta", "payload": {"id": native_id, "cwd": str(repo)}}
            )
            + "\n"
            + json.dumps(
                {
                    "type": "event_msg",
                    "payload": {"type": "user_message", "message": "IMPORTED_DELETE_PROBE"},
                }
            )
            + "\n"
        )
        import_env = dict(env)
        import_env.pop("BATON_TEST_NO_AUTO_IMPORT", None)

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.execvpe(str(binary), [str(binary)], import_env)
        set_size(master, args.width, args.height)
        transcript = bytearray()
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the import TUI did not show the composer")
        imported_id = wait_for_thread_title(
            home, "IMPORTED_DELETE_PROBE", args.timeout, master, transcript
        )
        checks.append(
            (
                "the startup scan imports the local Codex transcript",
                imported_id is not None,
            )
        )
        if imported_id is None:
            raise RuntimeError("the local Codex transcript was not imported")
        imported_prefix = imported_id[:8]
        for character in f"/delete {imported_prefix}":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "Delete this session?", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the imported delete confirmation did not open")
        import_dialog = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the imported target confirmation names its title and id",
                f"IMPORTED_DELETE_PROBE ({imported_prefix})" in import_dialog,
            )
        )
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "the imported session deletes and records its tombstone",
                wait_for_screen(
                    master,
                    "deleted IMPORTED_DELETE_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and not thread_exists(home, imported_id)
                and ("codex", native_id) in tombstone_rows(home),
            )
        )
        os.write(master, b"/quit\r")
        pump(master, 0.3, transcript)
        import_exit = reap(pid, 10)
        checks.append(("the import TUI exits cleanly", import_exit == 0))

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.execvpe(str(binary), [str(binary)], import_env)
        set_size(master, args.width, args.height)
        transcript = bytearray()
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the restart TUI did not show the composer")
        deadline = time.time() + 3.0
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.05)
        checks.append(
            (
                "a restart does not resurrect the deleted import",
                not any(
                    "IMPORTED_DELETE_PROBE" in title for _, title in thread_rows(home)
                )
                and ("codex", native_id) in tombstone_rows(home),
            )
        )
        os.write(master, b"/quit\r")
        pump(master, 0.3, transcript)
        restart_exit = reap(pid, 10)
        checks.append(("the restart TUI exits cleanly", restart_exit == 0))
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                os.write(master, b"/quit\r")
                pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(transcript)
        if log.exists():
            (evidence / "codex.log").write_text(log.read_text())
        failed = [name for name, ok in checks if not ok]
        passed = error is None and exit_code == 0 and not failed
        if error is None and failed:
            error = "failed checks: " + ", ".join(failed)
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
