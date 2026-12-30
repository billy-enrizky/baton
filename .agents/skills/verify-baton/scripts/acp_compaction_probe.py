#!/usr/bin/env python3
"""Prove ACP compaction reports reach the transcript as compact tool rows.

The fake agent reports a standard in-progress compaction, holds until the
running row is on screen, completes it, sends a summary chunk that must not
join the reply, sends OpenCode's session_info_update marker for a hidden
multi-line defect and an aborted compaction, then fails a standard compaction
with an error reason. The probe checks the live running row, the persisted
tool rows, the final reply, and that no summary or defect trace leaks.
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
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


FAKE_AGENT = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

release_running = os.environ["COMPACT_RELEASE_RUNNING"]
ready_finish = os.environ["COMPACT_READY_FINISH"]
release_finish = os.environ["COMPACT_RELEASE_FINISH"]
prompt_seen = os.environ["COMPACT_PROMPT_SEEN"]


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "acp-compact-1", "update": value},
    })


def mark(path, value):
    temporary = path + ".tmp"
    with open(temporary, "w", encoding="utf-8") as handle:
        json.dump(value, handle)
    os.replace(temporary, path)


def wait_for(path):
    for _ in range(3000):
        if os.path.exists(path):
            return
        time.sleep(0.01)
    raise SystemExit("probe never released " + path)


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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-compact-1"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        mark(prompt_seen, True)
        update({
            "sessionUpdate": "compaction_update",
            "compactionId": "c1",
            "status": "in_progress",
        })
        wait_for(release_running)
        update({
            "sessionUpdate": "compaction_update",
            "compactionId": "c1",
            "status": "completed",
        })
        update({
            "sessionUpdate": "compaction_summary_chunk",
            "compactionId": "c1",
            "content": {"type": "text", "text": "SUMMARY_MARKER"},
        })
        update({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "opencode/compaction": {
                    "status": "started",
                    "messageId": "m2",
                    "reason": "manual",
                }
            },
        })
        update({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "opencode/compaction": {
                    "status": "failed",
                    "messageId": "m2",
                    "reason": "manual",
                    "error": {
                        "type": "compaction.failed",
                        "message": "defect trace\nstack trace",
                    },
                }
            },
        })
        update({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "opencode/compaction": {
                    "status": "started",
                    "messageId": "m3",
                    "reason": "manual",
                }
            },
        })
        update({
            "sessionUpdate": "session_info_update",
            "_meta": {
                "opencode/compaction": {
                    "status": "failed",
                    "messageId": "m3",
                    "reason": "manual",
                    "error": {"type": "aborted", "message": "aborted"},
                }
            },
        })
        update({
            "sessionUpdate": "compaction_update",
            "compactionId": "c2",
            "status": "failed",
            "error": "quota exceeded",
        })
        mark(ready_finish, True)
        wait_for(release_finish)
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "final reply"},
        })
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-acp-compaction-"))
    home = root / "home"
    workdir = root / "work"
    home.mkdir()
    workdir.mkdir()
    agent = home / "fake_compaction_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    release_running = root / "release_running.go"
    ready_finish = root / "ready_finish.seen"
    release_finish = root / "release_finish.go"
    prompt_seen = root / "prompt.seen"
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "compact": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "env": {
                            "COMPACT_RELEASE_RUNNING": str(release_running),
                            "COMPACT_READY_FINISH": str(ready_finish),
                            "COMPACT_RELEASE_FINISH": str(release_finish),
                            "COMPACT_PROMPT_SEEN": str(prompt_seen),
                        },
                        "model": "fake-model",
                    }
                }
            }
        )
        + "\n"
    )
    evidence = Path(args.evidence_dir) / f"acp-compaction-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "compact"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    error = None
    running_row_seen = False
    mid_screen = ""
    final_screen = ""
    exit_code = None
    tool_rows: list[str] = []
    assistant_rows: list[str] = []
    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "Ask anything" in screen_text(transcript, args.width, args.height):
                break
        else:
            raise RuntimeError("the TUI did not show the composer")

        for character in "run compaction":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")

        deadline = time.time() + args.timeout
        while time.time() < deadline and not prompt_seen.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not prompt_seen.exists():
            raise RuntimeError("the fake agent never saw the prompt")

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            mid_screen = screen_text(transcript, args.width, args.height)
            if "compacting context" in mid_screen:
                running_row_seen = True
                break
            time.sleep(0.02)
        release_running.write_text("go\n")

        deadline = time.time() + args.timeout
        while time.time() < deadline and not ready_finish.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not ready_finish.exists():
            raise RuntimeError("the fake agent never finished sending compaction reports")

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "context compacted" in screen_text(transcript, args.width, args.height):
                break
            time.sleep(0.02)
        else:
            raise RuntimeError("the completed compaction row never rendered")
        release_finish.write_text("go\n")

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "final reply" in screen_text(transcript, args.width, args.height):
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("the final reply never rendered")
        pump(master, 0.3, transcript)
        final_screen = screen_text(transcript, args.width, args.height)

        connection = sqlite3.connect(home / "baton.sqlite")
        thread_row = connection.execute(
            "SELECT id FROM threads ORDER BY updated_at DESC LIMIT 1"
        ).fetchone()
        thread_id = thread_row[0] if thread_row else ""
        tool_rows = [
            row[0]
            for row in connection.execute(
                "SELECT text FROM messages WHERE role = 'tool' AND thread_id = ? ORDER BY id",
                (thread_id,),
            ).fetchall()
        ]
        assistant_rows = [
            row[0]
            for row in connection.execute(
                "SELECT text FROM messages WHERE role = 'assistant' AND thread_id = ? ORDER BY id",
                (thread_id,),
            ).fetchall()
        ]
        connection.close()
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        (evidence / "mid-screen.txt").write_text(mid_screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        exit_code = reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)

    checks = {
        "running compaction row shows on screen": running_row_seen,
        "completed compaction row renders": "context compacted" in final_screen,
        "failed compaction row keeps its reason": "failed: quota exceeded" in final_screen,
        "aborted compaction row renders cancelled": "cancelled" in final_screen,
        "OpenCode defect trace stays hidden": "stack trace" not in final_screen,
        "summary chunk never joins the transcript": "SUMMARY_MARKER" not in final_screen,
        "final reply renders": "final reply" in final_screen,
        "stored tool rows include the compact rows": any(
            "compact" in row for row in tool_rows
        )
        and any("context compacted" in row for row in tool_rows)
        and any("failed: quota exceeded" in row for row in tool_rows)
        and any("cancelled" in row for row in tool_rows),
        "stored transcript has no summary or defect trace": not any(
            "SUMMARY_MARKER" in row or "stack trace" in row
            for row in tool_rows + assistant_rows
        ),
        "last assistant message is the final reply": assistant_rows[-1:] == ["final reply"],
    }
    summary = {
        "passed": error is None and exit_code == 0 and all(checks.values()),
        "checks": checks,
        "running_row_seen": running_row_seen,
        "tool_rows": tool_rows,
        "assistant_rows": assistant_rows,
        "binary": binary_identity(binary),
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
