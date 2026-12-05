#!/usr/bin/env python3
"""Prove /remote shows a pending question and answers one option over the socket."""

from __future__ import annotations

import json
import os
import pty
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

BINARY = Path("target/debug/baton").resolve()
THREAD = "11111111-2222-4333-8444-555555555555"
GRANT = "00000000-0000-4000-8000-000000000000"
SECRET = "a" * 64


def response(request_id, result):
    return {"v": 1, "kind": "response", "id": request_id, "ok": True, "result": result}


def serve_fake_host(path: Path, seen: dict) -> threading.Event:
    import socket

    stop = threading.Event()
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(str(path))
    listener.listen(8)
    listener.settimeout(0.2)

    def loop():
        while not stop.is_set():
            try:
                conn, _ = listener.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                line = conn.makefile("rwb").readline()
                try:
                    frame = json.loads(line)
                except Exception:
                    continue
                command = frame.get("command")
                rid = frame.get("id")
                if command == "threads":
                    payload = {
                        "threads": [
                            {
                                "id": THREAD,
                                "title": "question thread",
                                "cwd": "/work/question",
                                "provider": "codex",
                                "running_turns": 1,
                            }
                        ]
                    }
                elif command == "messages":
                    payload = {
                        "thread_id": THREAD,
                        "cursor": 1,
                        "running_turns": 1,
                        "messages": [
                            {
                                "id": 1,
                                "turn": 1,
                                "role": "user",
                                "provider": "codex",
                                "model": None,
                                "text": "needs an answer",
                                "created_at": "2026-12-02T10:00:00.000Z",
                            }
                        ],
                    }
                elif command == "approvals":
                    payload = {"approvals": []}
                elif command == "questions":
                    pending = [] if seen.get("answered") else [
                        {
                            "request_id": "q-1",
                            "thread_id": THREAD,
                            "questions": [
                                {
                                    "id": "features",
                                    "header": "Features",
                                    "question": "Which features?",
                                    "options": [
                                        {"id": "option-0", "label": "CI", "description": "Keep it fast"},
                                        {"id": "option-1", "label": "Installer", "description": "Ship it"},
                                    ],
                                    "allow_custom": False,
                                    "multi_select": False,
                                    "secret": False,
                                }
                            ],
                        }
                    ]
                    payload = {"questions": pending}
                elif command == "answer":
                    args = frame.get("args") or {}
                    seen["answer"] = {
                        "request": args.get("request"),
                        "answers": args.get("answers"),
                    }
                    seen["answered"] = True
                    payload = {
                        "request_id": args.get("request"),
                        "thread_id": THREAD,
                        "prompts": 1,
                        "answered": True,
                        "replayed": False,
                    }
                else:
                    payload = {"error": f"unexpected command {command}"}
                text = json.dumps(response(rid, payload)) + "\n"
                try:
                    conn.sendall(text.encode())
                except OSError:
                    pass

    thread = threading.Thread(target=loop, daemon=True)
    thread.start()
    return stop


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.05, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-remote-question-"))
    home = root / "home"
    home.mkdir()
    seen: dict = {}
    stop = serve_fake_host(home / "serve.sock", seen)
    url = f"baton://local#grant={GRANT}&secret={SECRET}"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(root)
        os.execvpe(
            str(BINARY),
            [str(BINARY), "--yolo", "--mode", "single"],
            {
                **os.environ,
                "BATON_HOME": str(home),
                "TERM": "xterm-256color",
                "VISUAL": "/bin/true",
                "EDITOR": "/bin/true",
            },
        )
    set_size(master, 120, 36)
    transcript = bytearray()
    checks = {}
    try:
        assert wait_for(master, "Ask anything", 20, transcript, 120, 36), "composer"
        for ch in f"/remote {url}":
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks["picker lists the thread"] = wait_for(
            master, "question thread", 15, transcript, 120, 36
        )
        os.write(master, b"\r")
        checks["view shows the question"] = wait_for(
            master, "question: Which features?", 15, transcript, 120, 36
        )
        checks["view lists the options"] = wait_for(
            master, "options: 1 CI | 2 Installer", 5, transcript, 120, 36
        )
        os.write(master, b"2")
        checks["answer is reported"] = wait_for(
            master, "question q-1 answered (1 prompt(s))", 15, transcript, 120, 36
        )
        checks["socket received the option id"] = seen.get("answer") == {
            "request": "q-1",
            "answers": {"features": "option-1"},
        }
        checks["question leaves the view"] = wait_for(
            master, "question: Which features?", 2, transcript, 120, 36
        ) is False
        os.write(master, b"\x1b")
        checks["escape returns to the composer"] = wait_for(
            master, "Ask anything", 5, transcript, 120, 36
        )
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        stop.set()

    evidence = Path("local_docs/verification/evidence") / f"remote-question-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path("local_docs/verification/evidence") / "remote-question-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
