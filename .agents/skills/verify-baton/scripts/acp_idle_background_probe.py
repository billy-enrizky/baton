#!/usr/bin/env python3
"""Prove an ACP background roster clears after its turn settled.

A fake `grok` speaks ACP, replies with a detached terminal on the background
roster, and exits that terminal after the hold grace has settled the turn.
The TUI must keep the row and the background sleep inhibitor while the task
runs, clear the row and release the inhibitor when the late terminal exit
arrives through the idle pump, and accept the next prompt.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size, unique_suffix  # noqa: E402

FAKE_ACP_IDLE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

session_id = "fake-idle-acp"
exit_after = float(os.environ.get("FAKE_ACP_EXIT_AFTER", "2.5"))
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
            update({"sessionUpdate": "terminal_update", "terminalId": "term-1",
                    "command": "sleep 60"})
            update({"sessionUpdate": "state_update", "state": "idle",
                    "stopReason": "end_turn",
                    "background": [{"type": "terminal", "terminalId": "term-1"}]})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
            time.sleep(exit_after)
            update({"sessionUpdate": "terminal_update", "terminalId": "term-1",
                    "exitStatus": {"exitCode": 0}})
        else:
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "SECOND_REPLY"}})
            update({"sessionUpdate": "state_update", "state": "idle",
                    "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def inhibitor_counts(log: Path) -> tuple[int, int]:
    if not log.exists():
        return (0, 0)
    lines = log.read_text().splitlines()
    starts = sum(1 for line in lines if line.startswith("start"))
    stops = sum(1 for line in lines if line.startswith("stop"))
    return (starts, stops)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument(
        "--evidence-dir", default="local_docs/verification/evidence"
    )
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-acp-idle-background-"))
    home = root / "home"
    user_home = root / "user-home"
    repo = root / "repo"
    fake_bin = root / "bin"
    for directory in (home, user_home, repo, fake_bin):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("acp idle background probe\n")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
    subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=repo, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

    grok = fake_bin / "grok"
    grok.write_text(FAKE_ACP_IDLE)
    grok.chmod(0o755)

    inhibitor = root / "inhibitor.sh"
    inhibitor_log = root / "inhibitor.log"
    inhibitor.write_text(
        f"""#!/bin/sh
echo "start $$" >> '{inhibitor_log}'
trap 'echo "stop $$" >> '{inhibitor_log}'; exit 0' TERM
while :; do sleep 0.05; done
"""
    )
    inhibitor.chmod(0o755)

    evidence = Path(args.evidence_dir) / (
        f"acp-idle-background-{unique_suffix()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)

    transcript = bytearray()
    checks: dict[str, bool] = {
        "composer": False,
        "turn_settled": False,
        "background_row_at_settle": False,
        "settled_notice_at_settle": False,
        "inhibitor_held_at_settle": False,
        "row_cleared_after_exit": False,
        "inhibitor_released_after_exit": False,
        "second_prompt_reply": False,
    }
    summary: dict[str, object] = {}
    screen_settle = ""
    screen_clear = ""
    passed = False
    pid = -1
    master = -1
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
            env["BATON_ACP_BACKGROUND_HOLD_SECS"] = "1"
            env["BATON_KEEP_AWAKE_COMMAND"] = str(inhibitor)
            env["FAKE_ACP_EXIT_AFTER"] = "2.5"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", "grok", "-m", "grok-test"],
                env,
            )
        set_size(master, args.width, args.height)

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

        checks["composer"] = wait_screen("Ask anything", args.timeout)
        if not checks["composer"]:
            raise RuntimeError("the composer never appeared")

        os.write(master, b"start a server\r")
        checks["turn_settled"] = wait_screen("turn settled", 8.0)
        screen = screen_text(transcript, args.width, args.height)
        screen_settle = screen
        (evidence / "settled-screen.txt").write_text(screen + "\n")
        checks["background_row_at_settle"] = "sleep 60" in screen
        checks["settled_notice_at_settle"] = (
            "1 background task(s) still running" in " ".join(screen.split())
        )
        starts, stops = inhibitor_counts(inhibitor_log)
        checks["inhibitor_held_at_settle"] = starts > stops

        checks["row_cleared_after_exit"] = wait_screen_gone("sleep 60", 12.0)
        screen = screen_text(transcript, args.width, args.height)
        screen_clear = screen
        (evidence / "cleared-screen.txt").write_text(screen + "\n")
        deadline = time.time() + 3.0
        while time.time() < deadline:
            starts, stops = inhibitor_counts(inhibitor_log)
            if starts >= 1 and starts == stops:
                break
            pump(master, 0.05, transcript)
        checks["inhibitor_released_after_exit"] = starts >= 1 and starts == stops

        os.write(master, b"second prompt\r")
        checks["second_prompt_reply"] = wait_screen("SECOND_REPLY", 8.0)
        pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)

        summary = {
            "checks": checks,
            "inhibitor": {"starts": starts, "stops": stops},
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
    if screen_settle:
        summary["screen_settle"] = screen_settle
    if screen_clear:
        summary["screen_clear"] = screen_clear
    (evidence / "summary.json").write_text(json.dumps(summary, indent=1) + "\n")
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
