#!/usr/bin/env python3
"""Prove an in-progress /queue edit survives a TUI restart.

The probe seeds two queued rows into a throwaway store, hands the edit to the
real TUI composer, types a draft, stops the process, and restarts it. It checks
the restored line, submits it, and then proves a draft whose queued row was
removed is discarded instead of editing another item.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

WIDTH = 120
HEIGHT = 40
STAMP = "2026-12-19T00:00:00Z"


def seed_thread(binary: str, env: dict[str, str], cwd: Path, home: Path) -> str:
    created = subprocess.run(
        [binary, "-C", str(cwd), "new", "queue edit fixture"],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    if "created thread" not in created.stdout:
        raise RuntimeError(f"baton new did not create a thread: {created.stdout!r}")
    conn = sqlite3.connect(home / "baton.sqlite")
    row = conn.execute(
        "SELECT id FROM threads WHERE title = 'queue edit fixture' ORDER BY created_at DESC LIMIT 1"
    ).fetchone()
    if row is None:
        conn.close()
        raise RuntimeError("baton new left no thread row")
    thread_id = row[0]
    conn.execute(
        "UPDATE threads SET current_provider = 'claude', current_model = NULL, permission_mode = 'default' WHERE id = ?",
        (thread_id,),
    )
    for text in ("first", "second"):
        conn.execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, ?, ?)",
            (thread_id, text, STAMP),
        )
    conn.commit()
    conn.close()
    return thread_id


def start_tui(
    binary: str, env: dict[str, str], cwd: Path, thread_id: str
) -> tuple[int, int]:
    executable = str(Path(binary).resolve())
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(executable, [executable, "-t", thread_id], env)
    probe.set_size(master, WIDTH, HEIGHT)
    return pid, master


def screen_text(transcript: bytearray) -> str:
    screen = probe.Screen(WIDTH, HEIGHT)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_screen(
    master: int, transcript: bytearray, needle: str, timeout: float
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        probe.pump(master, 0.1, transcript)
        text = screen_text(transcript)
        if needle in text:
            return text
    return None


def type_text(master: int, transcript: bytearray, text: str) -> None:
    for character in text:
        os.write(master, character.encode())
        probe.pump(master, 0.01, transcript)


def stop_tui(pid: int, master: int, transcript: bytearray) -> int:
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    probe.pump(master, 0.2, transcript)
    return probe.reap(pid, 5)


def queue_state(
    home: Path, thread_id: str
) -> tuple[list[str], list[tuple[int, str]], bool]:
    conn = sqlite3.connect(home / "baton.sqlite")
    queued = [
        row[0]
        for row in conn.execute(
            "SELECT text FROM queued_messages WHERE thread_id = ? ORDER BY id",
            (thread_id,),
        )
    ]
    table = conn.execute(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'queue_edit_drafts'"
    ).fetchone()[0]
    drafts = (
        list(
            conn.execute(
                "SELECT queue_id, body FROM queue_edit_drafts WHERE thread_id = ?",
                (thread_id,),
            )
        )
        if table
        else []
    )
    conn.close()
    return queued, drafts, bool(table)


def queued_rows(home: Path, thread_id: str) -> list[tuple[int, str]]:
    conn = sqlite3.connect(home / "baton.sqlite")
    rows = list(
        conn.execute(
            "SELECT id, text FROM queued_messages WHERE thread_id = ? ORDER BY id",
            (thread_id,),
        )
    )
    conn.close()
    return rows


def fail(evidence: Path, stage: str, message: str, transcript: bytearray) -> None:
    (evidence / f"failure-{stage}.txt").write_text(screen_text(transcript) + "\n")
    (evidence / "failure.json").write_text(
        json.dumps({"stage": stage, "message": message}, indent=2) + "\n"
    )
    raise RuntimeError(f"{stage}: {message}")


def run(binary: str, timeout: float, evidence: Path) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-queue-edit-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-queue-edit-cwd-"))
    live_pid: int | None = None
    try:
        subprocess.run(
            ["git", "init", "-q"],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=10,
            check=True,
        )
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        thread_id = seed_thread(binary, env, cwd, home)
        second_id = queued_rows(home, thread_id)[1][0]

        transcript = bytearray()
        pid, master = start_tui(binary, env, cwd, thread_id)
        live_pid = pid
        first_screen = wait_screen(master, transcript, "Ask anything", timeout)
        if first_screen is None:
            fail(evidence, "first-ready", "the first TUI never became ready", transcript)
        os.write(master, b"/queue\r")
        if wait_screen(master, transcript, "queue | ", timeout) is None:
            fail(evidence, "first-picker", "the queue picker never opened", transcript)
        os.write(master, b"e")
        if wait_screen(master, transcript, "/queue edit 1 ", timeout) is None:
            fail(evidence, "first-handoff", "the picker did not hand the edit over", transcript)
        type_text(master, transcript, "rewritten draft")
        typed_screen = wait_screen(master, transcript, "rewritten draft", timeout)
        if typed_screen is None:
            fail(evidence, "first-typing", "the typed draft never appeared", transcript)
        (evidence / "typed-screen.txt").write_text(typed_screen + "\n")

        # Consume the head row behind the running TUI, then keep typing. The
        # draft must stay bound to the original second row.
        conn = sqlite3.connect(home / "baton.sqlite")
        conn.execute(
            "DELETE FROM queued_messages WHERE thread_id = ? AND text = 'first'",
            (thread_id,),
        )
        conn.commit()
        conn.close()
        type_text(master, transcript, "!")
        shifted_screen = wait_screen(master, transcript, "rewritten draft!", timeout)
        if shifted_screen is None:
            fail(evidence, "first-shift", "the draft did not survive a consumed head", transcript)
        (evidence / "shifted-screen.txt").write_text(shifted_screen + "\n")
        first_exit = stop_tui(pid, master, transcript)
        live_pid = None
        queued_before_restore, drafts_before_restore, drafts_table = queue_state(
            home, thread_id
        )

        transcript = bytearray()
        pid, master = start_tui(binary, env, cwd, thread_id)
        live_pid = pid
        restored_screen = wait_screen(master, transcript, "rewritten draft!", timeout)
        if restored_screen is None:
            restored_screen = screen_text(transcript)
        (evidence / "restored-screen.txt").write_text(restored_screen + "\n")
        applied_screen = ""
        if "/queue edit 1 rewritten draft!" in restored_screen:
            os.write(master, b"\r")
            applied = wait_screen(master, transcript, "edited queued item 1", timeout)
            if applied is not None:
                applied_screen = applied
        (evidence / "applied-screen.txt").write_text(applied_screen + "\n")
        second_exit = stop_tui(pid, master, transcript)
        live_pid = None
        queued_after_apply, drafts_after_apply, _ = queue_state(home, thread_id)

        conn = sqlite3.connect(home / "baton.sqlite")
        conn.execute(
            "INSERT INTO queued_messages (thread_id, text, created_at) VALUES (?, 'third', ?)",
            (thread_id, STAMP),
        )
        conn.commit()
        conn.close()

        transcript = bytearray()
        pid, master = start_tui(binary, env, cwd, thread_id)
        live_pid = pid
        if wait_screen(master, transcript, "Ask anything", timeout) is None:
            fail(evidence, "third-ready", "the third TUI never became ready", transcript)
        os.write(master, b"/queue\r")
        if wait_screen(master, transcript, "queue | ", timeout) is None:
            fail(evidence, "third-picker", "the queue picker never reopened", transcript)
        os.write(master, b"\x1b[B")
        os.write(master, b"e")
        if wait_screen(master, transcript, "/queue edit 2 ", timeout) is None:
            fail(evidence, "third-handoff", "the second edit never reached the composer", transcript)
        type_text(master, transcript, "stale draft")
        if wait_screen(master, transcript, "stale draft", timeout) is None:
            fail(evidence, "third-typing", "the stale draft never appeared", transcript)
        third_exit = stop_tui(pid, master, transcript)
        live_pid = None
        conn = sqlite3.connect(home / "baton.sqlite")
        conn.execute(
            "DELETE FROM queued_messages WHERE thread_id = ? AND text = 'third'",
            (thread_id,),
        )
        conn.commit()
        conn.close()

        transcript = bytearray()
        pid, master = start_tui(binary, env, cwd, thread_id)
        live_pid = pid
        if wait_screen(master, transcript, "Ask anything", timeout) is None:
            fail(evidence, "fourth-ready", "the fourth TUI never became ready", transcript)
        probe.pump(master, 1.0, transcript)
        stale_screen = screen_text(transcript)
        (evidence / "stale-screen.txt").write_text(stale_screen + "\n")
        fourth_exit = stop_tui(pid, master, transcript)
        live_pid = None
        queued_after_stale, drafts_after_stale, _ = queue_state(home, thread_id)

        checks = {
            "first TUI stops": first_exit in (0, -signal.SIGTERM),
            "the store has the draft table": drafts_table,
            "the draft row holds the typed text": bool(drafts_before_restore)
            and drafts_before_restore[0][1] == "rewritten draft!",
            "the draft keeps the original row after the head was consumed": bool(
                drafts_before_restore
            )
            and drafts_before_restore[0][0] == second_id,
            "the queue has the surviving row": queued_before_restore == ["second"],
            "the restarted TUI shows the draft": "rewritten draft!" in restored_screen,
            "the restored line carries the command": "/queue edit 1 rewritten draft!"
            in restored_screen,
            "submitting shows the edit notice": "edited queued item 1" in applied_screen,
            "submitting edits the queued row": queued_after_apply == ["rewritten draft!"],
            "the applied draft row is gone": drafts_after_apply == [],
            "the second TUI stops": second_exit in (0, -signal.SIGTERM),
            "the third TUI stops": third_exit in (0, -signal.SIGTERM),
            "the stale draft is not restored": "stale draft" not in stale_screen,
            "the stale draft row is discarded": drafts_after_stale == [],
            "the queue keeps the untouched item": queued_after_stale == ["rewritten draft!"],
            "the fourth TUI stops": fourth_exit in (0, -signal.SIGTERM),
        }
        result = {
            "passed": all(checks.values()),
            "binary": probe.binary_identity(Path(binary)),
            "thread_id": thread_id,
            "checks": [{"name": name, "passed": ok} for name, ok in checks.items()],
            "second_queue_id": second_id,
            "queued_before_restore": queued_before_restore,
            "drafts_table": drafts_table,
            "drafts_before_restore": drafts_before_restore,
            "queued_after_apply": queued_after_apply,
            "drafts_after_apply": drafts_after_apply,
            "queued_after_stale": queued_after_stale,
            "drafts_after_stale": drafts_after_stale,
            "evidence": str(evidence),
        }
        return result
    finally:
        if live_pid is not None:
            try:
                os.kill(live_pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            probe.reap(live_pid, 5)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(cwd, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    evidence = Path(args.evidence_dir) / f"queue-edit-draft-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    result = run(args.binary, args.timeout, evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for check in result["checks"]:
        print(("PASS" if check["passed"] else "FAIL"), check["name"])
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
