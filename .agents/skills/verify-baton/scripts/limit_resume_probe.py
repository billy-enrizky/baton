#!/usr/bin/env python3
"""Prove automatic resume after a provider limit reset in the real TUI.

A fake Codex app-server fails the first turn with a usage-limit error. The
store already holds a reached Codex window whose reset is a few seconds ahead.
The TUI must queue a retry, fire it after the reset, and show the second answer.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


counter_path = Path(os.environ["BATON_RESUME_COUNTER"])
native_id = f"fake-resume-{os.getpid()}"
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
        count = int(counter_path.read_text()) if counter_path.exists() else 0
        count += 1
        counter_path.write_text(str(count))
        turn_id = f"turn-{count}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        if count == 1:
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": native_id,
                    "turn": {
                        "id": turn_id,
                        "status": "failed",
                        "error": {"message": "usage limit reached"},
                    },
                },
            })
        else:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": native_id, "turnId": turn_id, "itemId": "resume-message", "delta": "RESUMED_OK"},
            })
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": native_id,
                    "turn": {
                        "id": turn_id,
                        "status": "completed",
                        "items": [{"type": "agentMessage", "id": "resume-message", "text": "RESUMED_OK"}],
                    },
                },
            })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def write_fake_codex(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)
    return path


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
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

    root = Path(tempfile.mkdtemp(prefix="baton-limit-resume-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    counter = root / "turn-count"
    evidence = Path(args.evidence_dir) / f"limit-resume-{int(time.time())}"
    for path in (home, workdir, fake_bin, evidence):
        path.mkdir(parents=True, exist_ok=True)
    write_fake_codex(fake_bin)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["BATON_RESUME_COUNTER"] = str(counter)

    reset_at = int(time.time()) + 6
    reported = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    info = {
        "plan_type": "subscription",
        "primary": {
            "used_percent": 100,
            "window_duration_mins": 300,
            "resets_at": reset_at,
        },
        "secondary": None,
        "credits_balance": None,
        "credits_unlimited": False,
        "windows": [],
        "spend": None,
        "reported_at": reported,
    }
    # Create the schema through a read-only CLI command, then seed the reached
    # Codex window the TUI hydrates at startup.
    subprocess.run(
        [str(binary), "threads", "--json"],
        cwd=workdir,
        env=env,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    database = sqlite3.connect(home / "baton.sqlite")
    database.execute(
        "INSERT OR REPLACE INTO provider_rate_limits (provider, info, updated_at) VALUES (?, ?, ?)",
        ("codex", json.dumps(info), reported),
    )
    database.commit()
    database.close()

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"hi\r")
        if not wait_for_screen(
            master, "retry queued for", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the failed limit turn did not queue a retry")
        if not wait_for_screen(
            master, "RESUMED_OK", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the queued retry did not run after the reset")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        (evidence / "screen-resumed.txt").write_text(text + "\n")
        if "RESUMED_OK" not in text:
            raise RuntimeError("the resumed answer is not on screen")
        if counter.read_text().strip() != "2":
            raise RuntimeError("the fake provider did not receive exactly two turns")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            if passed:
                os.write(master, b"\x1b")
                pump(master, 0.3, transcript)
                os.write(master, b"/quit\r")
                pump(master, 0.5, transcript)
            else:
                os.write(master, b"\x03\x03")
                pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
