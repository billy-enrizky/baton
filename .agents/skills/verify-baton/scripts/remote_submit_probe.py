#!/usr/bin/env python3
"""Prove /remote sends a prompt through the host and follows the new work."""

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

    def messages_payload():
        rows = [
            {
                "id": 1,
                "turn": 1,
                "role": "user",
                "provider": "codex",
                "model": None,
                "text": "first remote prompt",
                "created_at": "2026-12-02T10:00:00.000Z",
            }
        ]
        if seen.get("submitted"):
            rows.append(
                {
                    "id": 2,
                    "turn": 2,
                    "role": "assistant",
                    "provider": "codex",
                    "model": None,
                    "text": "REMOTE ACCEPTED PROMPT",
                    "created_at": "2026-12-02T10:00:05.000Z",
                }
            )
        return {
            "thread_id": THREAD,
            "cursor": len(rows),
            "running_turns": 1,
            "messages": rows,
        }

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
                                "title": "submit thread",
                                "cwd": "/work/submit",
                                "provider": "codex",
                                "running_turns": 1,
                            }
                        ]
                    }
                elif command == "messages":
                    payload = messages_payload()
                elif command == "approvals":
                    payload = {"approvals": []}
                elif command == "questions":
                    payload = {"questions": []}
                elif command == "submit":
                    args = frame.get("args") or {}
                    seen["submit"] = {
                        "thread": args.get("thread"),
                        "text": args.get("text"),
                        "key": args.get("idempotency_key"),
                    }
                    seen["submitted"] = True
                    payload = {
                        "thread_id": THREAD,
                        "accepted": True,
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
    root = Path(tempfile.mkdtemp(prefix="baton-remote-submit-"))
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
            master, "submit thread", 15, transcript, 120, 36
        )
        os.write(master, b"\r")
        checks["view shows the transcript"] = wait_for(
            master, "first remote prompt", 15, transcript, 120, 36
        )
        os.write(master, b"i")
        checks["composer names the send keys"] = wait_for(
            master, "enter send | esc cancel", 5, transcript, 120, 36
        )
        for ch in "ship it remotely":
            os.write(master, ch.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks["submit is accepted"] = wait_for(
            master, "remote 11111111 accepted the prompt", 15, transcript, 120, 36
        )
        checks["socket received the prompt"] = seen.get("submit", {}).get("text") == "ship it remotely"
        checks["socket received an idempotency key"] = bool(
            seen.get("submit", {}).get("key")
        )
        checks["follow shows the new message"] = wait_for(
            master, "REMOTE ACCEPTED PROMPT", 15, transcript, 120, 36
        )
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

    evidence = Path("local_docs/verification/evidence") / f"remote-submit-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, 120, 36))
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path("local_docs/verification/evidence") / "remote-submit-probe-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
