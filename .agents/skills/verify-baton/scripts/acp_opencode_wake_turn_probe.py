#!/usr/bin/env python3
"""Prove the OpenCode wake-turn dialect in the real TUI.

A configured fake `opencode` agent settles its first prompt with a background
terminal roster, then streams three self-started wake turns. Each wake turn
ends on the quiet timer, the first settles the prompt's background roster, a
task started during the second stays pinned until the third wake turn ends.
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
from tui_probe import Screen, binary_identity, pump, reap, set_size, unique_suffix  # noqa: E402

FAKE_OPENCODE = r'''#!/usr/bin/env python3
import json
import sys
import time

session_id = "fake-opencode-wake"
prompts = 0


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
            update({"sessionUpdate": "terminal_update", "terminalId": "bg-1",
                    "command": "sleep 60"})
            update({"sessionUpdate": "state_update", "state": "idle",
                    "stopReason": "end_turn",
                    "background": [{"type": "terminal", "terminalId": "bg-1"}]})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            time.sleep(2.0)
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "OPENCODE_WAKE_ONE"}})
            time.sleep(3.0)
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "OPENCODE_WAKE_TWO"}})
            update({"sessionUpdate": "terminal_update", "terminalId": "bg-2",
                    "command": "sleep 61"})
            update({"sessionUpdate": "state_update",
                    "background": [{"type": "terminal", "terminalId": "bg-2"}]})
            update({"sessionUpdate": "usage_update", "used": 2222, "size": 200000})
            time.sleep(3.0)
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "OPENCODE_WAKE_THREE"}})
        else:
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "EXTRA_PROMPT_REPLY"}})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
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
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-acp-opencode-wake-"))
    home = root / "home"
    user_home = root / "user-home"
    repo = root / "repo"
    for directory in (home, user_home, repo):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("acp opencode wake turn probe\n")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
    subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=repo, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

    agent = root / "fake_opencode.py"
    agent.write_text(FAKE_OPENCODE)
    agent.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "opencode-acp": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "model": "opencode-test",
                    }
                }
            }
        )
        + "\n"
    )

    evidence = Path(args.evidence_dir) / f"acp-opencode-wake-turn-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    transcript = bytearray()
    checks: dict[str, bool] = {
        "composer": False,
        "prompt_reply": False,
        "background_row_at_prompt": False,
        "wake_one_visible": False,
        "quiet_ends_wake_turn": False,
        "prior_background_settled": False,
        "wake_two_visible": False,
        "current_background_kept": False,
        "usage_keeps_wake_turn_open": False,
        "wake_three_visible": False,
        "pinned_background_settled": False,
        "wake_turns_stored_without_user_messages": False,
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

    def wait_screen_gone(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.03, transcript)
            if needle not in screen_text(transcript, args.width, args.height):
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
            env["TERM"] = "xterm-256color"
            env["NO_COLOR"] = "1"
            env["BATON_ACP_BACKGROUND_HOLD_SECS"] = "1"
            env["BATON_ACP_WAKE_QUIET_MS"] = "2000"
            env["BATON_ACP_WAKE_CALL_QUIET_MS"] = "2000"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", "opencode-acp"],
                env,
            )
        set_size(master, args.width, args.height)

        checks["composer"] = wait_screen("Ask anything", args.timeout)
        if not checks["composer"]:
            raise RuntimeError("the composer never appeared")

        os.write(master, b"start an opencode wake\r")
        checks["prompt_reply"] = wait_screen("PROMPT_REPLY", 8.0)
        checks["background_row_at_prompt"] = wait_screen("sleep 60", 5.0)
        screens["prompt"] = screen_text(transcript, args.width, args.height)

        checks["wake_one_visible"] = wait_screen("OPENCODE_WAKE_ONE", 8.0)
        wake_seen_at = time.monotonic()
        stored_two = wait_store(
            lambda state: any(
                turn["turn"] == 2 and turn["phase"] == "completed"
                for turn in (state.get("turns") or [])
            ),
            4.0,
        )
        quiet_elapsed = time.monotonic() - wake_seen_at
        checks["quiet_ends_wake_turn"] = (
            stored_two is not None and 1.5 <= quiet_elapsed < 5.0
        )
        screens["wake_one"] = screen_text(transcript, args.width, args.height)
        checks["prior_background_settled"] = wait_screen_gone("sleep 60", 3.0)

        checks["wake_two_visible"] = wait_screen("OPENCODE_WAKE_TWO", 8.0)
        wake_two_seen_at = time.monotonic()
        stored_three = wait_store(
            lambda state: any(
                turn["turn"] == 3 and turn["phase"] == "completed"
                for turn in (state.get("turns") or [])
            ),
            4.0,
        )
        wake_two_elapsed = time.monotonic() - wake_two_seen_at
        screens["wake_two"] = screen_text(transcript, args.width, args.height)
        checks["current_background_kept"] = (
            stored_three is not None
            and "sleep 61" in screen_text(transcript, args.width, args.height)
        )
        checks["usage_keeps_wake_turn_open"] = (
            stored_three is not None and 1.5 <= wake_two_elapsed < 5.0
        )

        checks["wake_three_visible"] = wait_screen("OPENCODE_WAKE_THREE", 8.0)
        stored_four = wait_store(
            lambda state: any(
                turn["turn"] == 4 and turn["phase"] == "completed"
                for turn in (state.get("turns") or [])
            ),
            4.0,
        )
        checks["pinned_background_settled"] = (
            stored_four is not None
            and wait_screen_gone("sleep 61", 3.0)
        )
        screens["wake_three"] = screen_text(transcript, args.width, args.height)

        final_store = read_store(home / "baton.sqlite")
        messages = final_store.get("messages") or []
        turns = final_store.get("turns") or []

        def wake_turn_text(turn_number: int, text: str) -> bool:
            return any(
                message["turn"] == turn_number
                and message["role"] == "assistant"
                and message["text"] == text
                for message in messages
            )

        def wake_turn_has_no_user(turn_number: int) -> bool:
            return not any(
                message["turn"] == turn_number and message["role"] == "user"
                for message in messages
            )

        checks["wake_turns_stored_without_user_messages"] = (
            all(
                any(turn["turn"] == number and turn["phase"] == "completed" for turn in turns)
                for number in (2, 3, 4)
            )
            and wake_turn_text(2, "OPENCODE_WAKE_ONE")
            and wake_turn_text(3, "OPENCODE_WAKE_TWO")
            and wake_turn_text(4, "OPENCODE_WAKE_THREE")
            and all(wake_turn_has_no_user(number) for number in (2, 3, 4))
        )

        os.write(master, b"/quit\r")
        pump(master, 0.4, transcript)

        summary = {
            "checks": checks,
            "store": final_store,
            "binary": binary_identity(binary),
        }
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
    shutil.rmtree(root, ignore_errors=True)
    if passed:
        latest = Path(args.evidence_dir) / "acp-opencode-wake-turn-latest.path"
        latest.write_text(str(evidence) + "\n")
        print(json.dumps({"passed": True, "evidence": str(evidence), "checks": checks}, indent=1))
    else:
        print(json.dumps(summary, indent=1), file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
