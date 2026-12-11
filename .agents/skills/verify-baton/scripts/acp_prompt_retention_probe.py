#!/usr/bin/env python3
"""Prove an ACP session stays readable until its prompt RPC settles."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


FAKE_AGENT = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

result_path = os.environ["RETENTION_RESULT"]
go_path = os.environ["RETENTION_GO"]


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "acp-retention-1", "update": value},
    })


def read_response(expected):
    for line in sys.stdin:
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        if frame.get("id") == expected:
            return frame
    raise SystemExit("baton closed the ACP stream before answering")


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-retention-1"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "idle seen"},
        })
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        for _ in range(3000):
            if os.path.exists(go_path):
                break
            time.sleep(0.01)
        else:
            raise SystemExit("baton never settled the foreground turn")
        send({
            "jsonrpc": "2.0",
            "id": "late-read",
            "method": "fs/read_text_file",
            "params": {
                "sessionId": "acp-retention-1",
                "path": "notes.txt",
                "line": 1,
                "limit": 4,
            },
        })
        late = read_response("late-read")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        send({
            "jsonrpc": "2.0",
            "id": "closed-read",
            "method": "fs/read_text_file",
            "params": {
                "sessionId": "acp-retention-1",
                "path": "notes.txt",
                "line": 1,
                "limit": 4,
            },
        })
        closed = read_response("closed-read")
        temporary_path = result_path + ".tmp"
        with open(temporary_path, "w", encoding="utf-8") as handle:
            json.dump({"late": late, "closed": closed}, handle)
        os.replace(temporary_path, result_path)
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=110)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-acp-retention-"))
    home = root / "home"
    workdir = root / "work"
    home.mkdir()
    workdir.mkdir()
    (workdir / "notes.txt").write_text("one\ntwo\nthree\nfour\n")
    agent = home / "fake_retention_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    result_path = root / "result.json"
    go_path = root / "late-read.go"
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "retention": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "env": {
                            "RETENTION_RESULT": str(result_path),
                            "RETENTION_GO": str(go_path),
                        },
                        "model": "fake-model",
                    }
                }
            }
        )
        + "\n"
    )
    evidence = Path(args.evidence_dir) / f"acp-prompt-retention-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "retention"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    error = None
    result = None
    thread_id = None
    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "Ask anything" in screen_text(transcript, args.width, args.height):
                break
        else:
            raise RuntimeError("the TUI did not show the composer")
        for character in "check the retained prompt":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            status = subprocess.run(
                [str(binary), "-C", str(workdir), "status", "--json"],
                env={**os.environ, "BATON_HOME": str(home)},
                capture_output=True,
                text=True,
                timeout=5,
            )
            if status.returncode == 0:
                try:
                    value = json.loads(status.stdout)
                except json.JSONDecodeError:
                    value = {}
                latest = value.get("latest_turn") or {}
                if latest.get("phase") == "completed":
                    break
            time.sleep(0.05)
        else:
            raise RuntimeError("the foreground turn never reached completed")
        go_path.write_text("read\n")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if result_path.is_file():
                break
        else:
            raise RuntimeError("the fake agent did not receive both client file responses")
        result = json.loads(result_path.read_text())
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        exit_code = reap(pid, 5)
        try:
            listed = subprocess.run(
                [str(binary), "-C", str(workdir), "threads", "--json"],
                env={**os.environ, "BATON_HOME": str(home)},
                capture_output=True,
                text=True,
                timeout=5,
                check=True,
            )
            rows = json.loads(listed.stdout)
            if isinstance(rows, dict):
                rows = rows.get("threads", [])
            if rows:
                thread_id = rows[0].get("thread_id")
        except (OSError, subprocess.SubprocessError, ValueError):
            pass
        shutil.rmtree(root, ignore_errors=True)

    late_text = (
        result.get("late", {}).get("result", {}).get("content") if isinstance(result, dict) else None
    )
    closed_error = (
        result.get("closed", {}).get("error", {}).get("message")
        if isinstance(result, dict)
        else None
    )
    summary = {
        "passed": (
            error is None
            and exit_code == 0
            and late_text == "one\ntwo\nthree\nfour"
            and isinstance(closed_error, str)
            and "inactive session" in closed_error
        ),
        "binary": binary_identity(binary),
        "late_read": late_text,
        "closed_read_error": closed_error,
        "thread_id": thread_id,
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
