#!/usr/bin/env python3
"""Prove a self-started ACP update opens an inferred wake turn in the real TUI.

A fake `grok` speaks ACP: it answers the first prompt, then after the turn
settles it sends a message chunk the user never asked for. The TUI must show
that self-started reply, store it under a second turn with no user message,
settle the turn on the quiet timer, and still take the next prompt. A third
prompt is stopped with Ctrl+C: the chunk that trails the Stop must open no
wake turn while the stop grace holds, and a chunk sent after the grace must
open one.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size, unique_suffix  # noqa: E402

FAKE_ACP_WAKE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

session_id = "fake-wake-acp"
wake_after = float(os.environ.get("FAKE_ACP_WAKE_AFTER", "0.5"))
after_stop_wait = float(os.environ.get("FAKE_ACP_AFTER_STOP_WAIT", "1.4"))
prompts = 0
open_prompt = None


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(value):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": session_id, "update": value}})


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": session_id}})
    elif method in ("session/resume", "session/load"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        prompts += 1
        if prompts == 1:
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "PROMPT_REPLY"}})
            update({"sessionUpdate": "state_update", "state": "idle",
                    "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            time.sleep(wake_after)
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "SELF_STARTED_WAKE_REPLY"}})
        elif prompts == 2:
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "SECOND_PROMPT_REPLY"}})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        else:
            open_prompt = request_id
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "THIRD_PROMPT_REPLY"}})
    elif method == "session/cancel":
        if open_prompt is None:
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        else:
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
            update({"sessionUpdate": "state_update", "state": "idle",
                    "stopReason": "cancelled"})
            send({"jsonrpc": "2.0", "id": open_prompt,
                  "result": {"stopReason": "cancelled"}})
            open_prompt = None
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "TRAILING_AFTER_STOP"}})
            time.sleep(after_stop_wait)
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "LATE_WAKE_REPLY"}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def read_store(db: Path) -> dict[str, object]:
    if not db.exists():
        return {"exists": False}
    try:
        connection = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1.0)
        connection.row_factory = sqlite3.Row
        messages = [
            dict(row)
            for row in connection.execute(
                "SELECT turn, role, text FROM messages ORDER BY id"
            ).fetchall()
        ]
        turns = [
            dict(row)
            for row in connection.execute(
                "SELECT turn, phase FROM turns ORDER BY turn"
            ).fetchall()
        ]
        connection.close()
        return {"exists": True, "messages": messages, "turns": turns}
    except sqlite3.Error as error:
        return {"exists": True, "error": str(error)}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-acp-wake-turn-"))
    home = root / "home"
    user_home = root / "user-home"
    repo = root / "repo"
    fake_bin = root / "bin"
    for directory in (home, user_home, repo, fake_bin):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("acp wake turn probe\n")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
    subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=repo, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

    grok = fake_bin / "grok"
    grok.write_text(FAKE_ACP_WAKE)
    grok.chmod(0o755)

    evidence = Path(args.evidence_dir) / f"acp-wake-turn-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    transcript = bytearray()
    checks: dict[str, bool] = {
        "composer": False,
        "prompt_reply": False,
        "self_started_reply_visible": False,
        "wake_turn_stored_without_a_user_message": False,
        "second_prompt_reply": False,
        "third_prompt_reply": False,
        "stop_interrupted": False,
        "trailing_frame_ignored": False,
        "late_wake_after_stop_grace": False,
    }
    summary: dict[str, object] = {}
    screens: dict[str, str] = {}
    passed = False
    pid = -1
    master = -1

    def wait_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.03, transcript)
            if needle in screen_text(transcript, args.width, args.height):
                return True
        return False

    def wait_store(check, timeout: float) -> dict[str, object] | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            state = read_store(home / "baton.sqlite")
            if check(state):
                return state
            pump(master, 0.05, transcript)
        return None

    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            env = os.environ.copy()
            for key in list(env):
                if key.endswith(("_API_KEY", "_AUTH_TOKEN")) or key in (
                    "OPENAI_API_KEY",
                    "ANTHROPIC_API_KEY",
                ):
                    del env[key]
            env["HOME"] = str(user_home)
            env["BATON_HOME"] = str(home)
            env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
            env["XDG_CONFIG_HOME"] = str(user_home / ".config")
            env["XDG_DATA_HOME"] = str(user_home / ".local" / "share")
            env["CODEX_HOME"] = str(user_home / ".codex")
            env["CLAUDE_CONFIG_DIR"] = str(user_home / ".claude")
            env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
            env["TERM"] = "xterm-256color"
            env["NO_COLOR"] = "1"
            env["BATON_ACP_WAKE_QUIET_MS"] = "700"
            env["BATON_ACP_WAKE_STOP_GRACE_MS"] = "1200"
            env["FAKE_ACP_WAKE_AFTER"] = "0.5"
            env["FAKE_ACP_AFTER_STOP_WAIT"] = "1.4"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", "grok", "-m", "grok-test"],
                env,
            )
        set_size(master, args.width, args.height)

        checks["composer"] = wait_screen("Ask anything", args.timeout)
        if not checks["composer"]:
            raise RuntimeError("the composer never appeared")

        os.write(master, b"start a wake\r")
        checks["prompt_reply"] = wait_screen("PROMPT_REPLY", 8.0)
        checks["self_started_reply_visible"] = wait_screen("SELF_STARTED_WAKE_REPLY", 12.0)
        screens["self_started"] = screen_text(transcript, args.width, args.height)

        def wake_stored(state: dict[str, object]) -> bool:
            turns = state.get("turns") or []
            messages = state.get("messages") or []
            if not any(
                turn["turn"] == 2 and turn["phase"] == "completed" for turn in turns
            ):
                return False
            if not any(
                message["turn"] == 2
                and message["role"] == "assistant"
                and message["text"] == "SELF_STARTED_WAKE_REPLY"
                for message in messages
            ):
                return False
            return not any(
                message["turn"] == 2 and message["role"] == "user"
                for message in messages
            )

        stored = wait_store(wake_stored, 8.0)
        checks["wake_turn_stored_without_a_user_message"] = stored is not None
        if stored is not None:
            summary["store"] = stored
            (evidence / "store.json").write_text(json.dumps(stored, indent=1) + "\n")

        os.write(master, b"second prompt\r")
        checks["second_prompt_reply"] = wait_screen("SECOND_PROMPT_REPLY", 8.0)
        screens["second_prompt"] = screen_text(transcript, args.width, args.height)

        os.write(master, b"third prompt\r")
        checks["third_prompt_reply"] = wait_screen("THIRD_PROMPT_REPLY", 8.0)
        os.write(master, b"\x03")

        def stopped(state: dict[str, object]) -> bool:
            turns = state.get("turns") or []
            return any(
                turn["turn"] == 4 and turn["phase"] == "interrupted" for turn in turns
            )

        checks["stop_interrupted"] = wait_store(stopped, 6.0) is not None
        # Inside the 1.2 s stop grace: the chunk that trails the Stop must not
        # appear on screen or open a wake turn.
        pump(master, 0.5, transcript)
        trailing_screen = screen_text(transcript, args.width, args.height)
        mid_store = read_store(home / "baton.sqlite")
        mid_messages = mid_store.get("messages") or []
        trailing_stored = any(
            "TRAILING_AFTER_STOP" in str(message.get("text", ""))
            for message in mid_messages
        )
        checks["trailing_frame_ignored"] = (
            "TRAILING_AFTER_STOP" not in trailing_screen and not trailing_stored
        )
        screens["after_stop"] = trailing_screen

        checks["late_wake_after_stop_grace"] = wait_screen("LATE_WAKE_REPLY", 10.0)
        screens["late_wake"] = screen_text(transcript, args.width, args.height)

        def late_wake_stored(state: dict[str, object]) -> bool:
            turns = state.get("turns") or []
            messages = state.get("messages") or []
            if not any(
                turn["turn"] == 5 and turn["phase"] == "completed" for turn in turns
            ):
                return False
            if not any(
                message["turn"] == 5
                and message["role"] == "assistant"
                and message["text"] == "LATE_WAKE_REPLY"
                for message in messages
            ):
                return False
            if any(
                "TRAILING_AFTER_STOP" in str(message.get("text", ""))
                for message in messages
            ):
                return False
            return not any(
                message["turn"] == 5 and message["role"] == "user"
                for message in messages
            )

        late_stored = wait_store(late_wake_stored, 8.0)
        checks["late_wake_after_stop_grace"] = (
            checks["late_wake_after_stop_grace"] and late_stored is not None
        )
        if late_stored is not None:
            summary["store_after_stop"] = late_stored
            (evidence / "store-after-stop.json").write_text(
                json.dumps(late_stored, indent=1) + "\n"
            )

        pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)

        summary["checks"] = checks
        summary["binary"] = binary_identity(binary)
        passed = all(checks.values())
        if not passed:
            failed = [name for name, ok in checks.items() if not ok]
            summary["failed"] = failed
            raise RuntimeError("failed checks: " + ", ".join(failed))
    except Exception as exc:  # noqa: BLE001
        summary["error"] = str(exc)
        summary["checks"] = checks
        summary["screen"] = screen_text(transcript, args.width, args.height)
    finally:
        if pid > 0:
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
            reap(pid, 3.0)
    summary["passed"] = passed
    summary["evidence"] = str(evidence)
    for name, text in screens.items():
        (evidence / f"{name}-screen.txt").write_text(text + "\n")
    (evidence / "summary.json").write_text(json.dumps(summary, indent=1) + "\n")
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
