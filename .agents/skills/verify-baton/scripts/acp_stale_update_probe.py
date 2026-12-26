#!/usr/bin/env python3
"""Prove a session/update queued after a reply does not join the next turn.

The fake agent also reports a goal during turn 1 and clears it in the queued
batch after the reply: the stored thread goal must keep the turn-1 value and
clear when the next prompt drains the session-scoped update.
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

prompt2_path = os.environ["STALE_PROMPT2"]
release_path = os.environ["STALE_RELEASE"]
sent_path = os.environ["STALE_SENT"]
count_path = os.environ["STALE_COUNT"]


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "acp-stale-1", "update": value},
    })


def mark(path, value):
    temporary = path + ".tmp"
    with open(temporary, "w", encoding="utf-8") as handle:
        json.dump(value, handle)
    os.replace(temporary, path)


prompts = 0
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-stale-1"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        prompts += 1
        mark(count_path, prompts)
        if prompts == 1:
            update({
                "sessionUpdate": "session_info_update",
                "_meta": {"opencode/goal": {"objective": "probe goal", "status": "active"}},
            })
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "first reply"},
            })
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            time.sleep(0.08)
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "STALE_AFTER_REPLY"},
            })
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            update({
                "sessionUpdate": "session_info_update",
                "_meta": {"opencode/goal": None},
            })
            update({"sessionUpdate": "usage_update", "used": 1234, "size": 200000})
            mark(sent_path, True)
        else:
            mark(prompt2_path, True)
            for _ in range(3000):
                if os.path.exists(release_path):
                    break
                time.sleep(0.01)
            else:
                raise SystemExit("baton never released the second prompt")
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "second reply"},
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
    parser.add_argument("--width", type=int, default=110)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-acp-stale-"))
    home = root / "home"
    workdir = root / "work"
    home.mkdir()
    workdir.mkdir()
    agent = home / "fake_stale_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    prompt2_path = root / "prompt2.seen"
    release_path = root / "release.go"
    sent_path = root / "stale.sent"
    count_path = root / "prompt.count"
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "stale": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "env": {
                            "STALE_PROMPT2": str(prompt2_path),
                            "STALE_RELEASE": str(release_path),
                            "STALE_SENT": str(sent_path),
                            "STALE_COUNT": str(count_path),
                        },
                        "model": "fake-model",
                    }
                }
            }
        )
        + "\n"
    )
    evidence = Path(args.evidence_dir) / f"acp-stale-update-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "stale"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    error = None
    turn_two_phase = None
    stale_visible_mid_turn = None
    last_assistant_text = None
    goal_after_turn_one = None
    goal_after_turn_two = None
    turn_one_screen_seen = False
    turn_two_screen_seen = False
    final_screen = ""
    exit_code = None

    def thread_goal() -> str | None:
        connection = sqlite3.connect(home / "baton.sqlite")
        row = connection.execute(
            "SELECT goal FROM threads ORDER BY updated_at DESC LIMIT 1"
        ).fetchone()
        connection.close()
        return row[0] if row else None

    def status_phase() -> str | None:
        status = subprocess.run(
            [str(binary), "-C", str(workdir), "status", "--json"],
            env={**os.environ, "BATON_HOME": str(home)},
            capture_output=True,
            text=True,
            timeout=5,
        )
        if status.returncode != 0:
            return None
        value = json.loads(status.stdout)
        return (value.get("latest_turn") or {}).get("phase")

    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "Ask anything" in screen_text(transcript, args.width, args.height):
                break
        else:
            raise RuntimeError("the TUI did not show the composer")

        for character in "turn one":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if status_phase() == "completed":
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("turn 1 never reached completed")
        deadline = time.time() + args.timeout
        while time.time() < deadline and not sent_path.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not sent_path.exists():
            raise RuntimeError("the fake agent never queued its stale updates")
        goal_after_turn_one = thread_goal()
        # Let the adapter reader task push the queued frames into the
        # notification channel before the next prompt is written.
        pump(master, 0.2, transcript)
        turn_one_screen_seen = "first reply" in screen_text(transcript, args.width, args.height)

        for character in "turn two":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        while time.time() < deadline and not prompt2_path.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not prompt2_path.exists():
            raise RuntimeError("the fake agent never saw the second prompt")
        pump(master, 0.25, transcript)
        turn_two_phase = status_phase()
        stale_visible_mid_turn = "STALE_AFTER_REPLY" in screen_text(
            transcript, args.width, args.height
        )
        release_path.write_text("go\n")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if status_phase() == "completed":
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("turn 2 never reached completed")
        pump(master, 0.3, transcript)
        final_screen = screen_text(transcript, args.width, args.height)
        turn_two_screen_seen = "second reply" in final_screen
        connection = sqlite3.connect(home / "baton.sqlite")
        rows = connection.execute(
            "SELECT text FROM messages WHERE role = 'assistant' ORDER BY id DESC LIMIT 1"
        ).fetchall()
        connection.close()
        last_assistant_text = rows[0][0] if rows else None
        goal_after_turn_two = thread_goal()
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
        shutil.rmtree(root, ignore_errors=True)

    checks = {
        "turn 1 shows its reply": turn_one_screen_seen,
        "turn 2 is still running while the agent withholds its reply": turn_two_phase
        not in (None, "completed"),
        "stale update is not visible during turn 2": stale_visible_mid_turn is False,
        "turn 2 shows its own reply": turn_two_screen_seen,
        "last assistant message is turn 2's reply": last_assistant_text == "second reply",
        "stale update is not in the transcript": "STALE_AFTER_REPLY" not in final_screen,
        "goal reported in turn 1 is stored": goal_after_turn_one == "probe goal",
        "goal clear queued after the reply is applied": goal_after_turn_two is None,
    }
    summary = {
        "passed": error is None and exit_code == 0 and all(checks.values()),
        "checks": checks,
        "turn_two_phase": turn_two_phase,
        "stale_visible_mid_turn": stale_visible_mid_turn,
        "last_assistant_text": last_assistant_text,
        "goal_after_turn_one": goal_after_turn_one,
        "goal_after_turn_two": goal_after_turn_two,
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
