#!/usr/bin/env python3
"""Prove a finished turn keeps one user row and one reply in the transcript.

The TUI shows an optimistic user row the moment Enter is pressed. The engine
echo adopts that row (`id` becomes `-turn`) and the store writes the durable
row (`id` > 0). When the turn finishes the TUI merges the stored rows after the
newest loaded id, so a provisional row must never be used as that cursor and
must not stay beside the row that replaced it.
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

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


native_id = f"fake-native-{os.getpid()}"
turns = 0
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
        turns += 1
        turn_id = f"fake-turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        release = os.environ.get(f"RELEASE_{turns}")
        if release:
            deadline = time.time() + 30
            while time.time() < deadline and not os.path.exists(release):
                time.sleep(0.02)
        reply = f"REPLY_{turns}"
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {
            "threadId": native_id, "turnId": turn_id,
            "itemId": f"fake-message-{turns}", "delta": reply}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id,
            "turn": {"id": turn_id, "status": "completed",
                     "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": reply}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def only_thread_id(home: Path) -> str:
    connection = sqlite3.connect(home / "baton.sqlite")
    ids = [row[0] for row in connection.execute("SELECT id FROM threads").fetchall()]
    connection.close()
    if len(ids) != 1:
        raise RuntimeError(f"expected one isolated thread, found {len(ids)}")
    return ids[0]


def turn_phase(home: Path, thread_id: str, turn: int) -> str:
    connection = sqlite3.connect(home / "baton.sqlite")
    row = connection.execute(
        "SELECT phase FROM turns WHERE thread_id = ? AND turn = ?",
        (thread_id, turn),
    ).fetchone()
    connection.close()
    return row[0] if row else ""


def rows_for_turn(home: Path, thread_id: str, turn: int, role: str) -> list[str]:
    connection = sqlite3.connect(home / "baton.sqlite")
    rows = [
        row[0]
        for row in connection.execute(
            "SELECT text FROM messages WHERE thread_id = ? AND turn = ? AND role = ? ORDER BY id",
            (thread_id, turn, role),
        ).fetchall()
    ]
    connection.close()
    return rows


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-pending-row-"))
    home = root / "home"
    user_home = root / "user-home"
    repo = root / "repo"
    fake_bin = root / "bin"
    release_first = root / "release-1.go"
    release_second = root / "release-2.go"
    for directory in (home, user_home, repo, fake_bin):
        directory.mkdir()
    evidence = Path(args.evidence_dir) / f"pending-row-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    first_prompt = "first prompt"
    second_prompt = "second prompt"
    RUNNING_HINT = "steers the live turn"
    checks: dict[str, bool] = {}
    error: str | None = None
    screen_first = ""
    screen_second = ""
    transcript = bytearray()
    pid = -1
    master = -1
    exit_code = 1
    try:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX)
        agent.chmod(0o755)
        codex = fake_bin / "codex"
        codex.write_text(
            "#!/bin/sh\nexec " + repr(sys.executable) + " " + repr(str(agent)) + ' "$@"\n'
        )
        codex.chmod(0o755)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
        subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=repo, check=True)
        (repo / "README.md").write_text("pending row probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            env = os.environ.copy()
            for key in list(env):
                if key.endswith(("_API_KEY", "_AUTH_TOKEN")) or key in ("OPENAI_API_KEY",):
                    del env[key]
            env["HOME"] = str(user_home)
            env["BATON_HOME"] = str(home)
            env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
            env["XDG_CONFIG_HOME"] = str(user_home / ".config")
            env["XDG_DATA_HOME"] = str(user_home / ".local" / "share")
            env["CODEX_HOME"] = str(user_home / ".codex")
            env["CLAUDE_CONFIG_DIR"] = str(user_home / ".claude")
            env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
            env["RELEASE_1"] = str(release_first)
            env["RELEASE_2"] = str(release_second)
            env["TERM"] = "xterm-256color"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-C", str(repo)],
                env,
            )
        set_size(master, args.width, args.height)

        def wait_screen(needle: str, timeout: float) -> bool:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.02, transcript)
                if needle in screen_text(transcript, args.width, args.height):
                    return True
            return False

        def wait_screen_gone(needle: str, timeout: float) -> bool:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.02, transcript)
                if needle not in screen_text(transcript, args.width, args.height):
                    return True
            return False

        def wait_phase(thread_id: str, turn: int, timeout: float) -> str:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.02, transcript)
                phase = turn_phase(home, thread_id, turn)
                if phase == "completed":
                    return phase
            return turn_phase(home, thread_id, turn)

        if not wait_screen("Ask anything", 20):
            raise RuntimeError("the composer never appeared")

        os.write(master, first_prompt.encode())
        os.write(master, b"\r")
        first_running_seen = wait_screen(RUNNING_HINT, args.timeout)
        if not first_running_seen:
            raise RuntimeError("the first turn never showed its running hint")
        release_first.write_text("go\n")
        if not wait_screen("REPLY_1", args.timeout):
            raise RuntimeError("the first reply never rendered")
        first_settled_seen = wait_screen_gone(RUNNING_HINT, args.timeout)
        if not first_settled_seen:
            raise RuntimeError("the first turn never left its running hint")
        thread_id = only_thread_id(home)
        first_phase = wait_phase(thread_id, 1, args.timeout)
        pump(master, 0.2, transcript)
        screen_first = screen_text(transcript, args.width, args.height)

        os.write(master, second_prompt.encode())
        os.write(master, b"\r")
        second_running_seen = wait_screen(RUNNING_HINT, args.timeout)
        if not second_running_seen:
            raise RuntimeError("the second turn never showed its running hint")
        release_second.write_text("go\n")
        if not wait_screen("REPLY_2", args.timeout):
            raise RuntimeError("the second reply never rendered")
        second_settled_seen = wait_screen_gone(RUNNING_HINT, args.timeout)
        if not second_settled_seen:
            raise RuntimeError("the second turn never left its running hint")
        second_phase = wait_phase(thread_id, 2, args.timeout)
        pump(master, 0.2, transcript)
        screen_second = screen_text(transcript, args.width, args.height)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)

        first_user_rows = rows_for_turn(home, thread_id, 1, "user")
        first_assistant_rows = rows_for_turn(home, thread_id, 1, "assistant")
        second_user_rows = rows_for_turn(home, thread_id, 2, "user")
        second_assistant_rows = rows_for_turn(home, thread_id, 2, "assistant")
        checks = {
            "the first turn shows its running hint": first_running_seen,
            "the first turn leaves its running hint before the snapshot": first_settled_seen,
            "the second turn shows its running hint": second_running_seen,
            "the second turn leaves its running hint before the snapshot": second_settled_seen,
            "the first turn settles completed": first_phase == "completed",
            "the second turn settles completed": second_phase == "completed",
            "the store keeps one first user row": first_user_rows == [first_prompt],
            "the store keeps one first assistant row": first_assistant_rows == ["REPLY_1"],
            "the store keeps one second user row": second_user_rows == [second_prompt],
            "the store keeps one second assistant row": second_assistant_rows == ["REPLY_2"],
            "the first turn renders its prompt row once": screen_first.count("› " + first_prompt) == 1,
            "the first turn renders its reply once": screen_first.count("REPLY_1") == 1,
            "the second turn renders the first prompt row once": screen_second.count("› " + first_prompt) == 1,
            "the second turn renders its prompt row once": screen_second.count("› " + second_prompt) == 1,
            "the second turn renders both replies once": screen_second.count("REPLY_1") == 1
            and screen_second.count("REPLY_2") == 1,
        }
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
    finally:
        (evidence / "screen-first.txt").write_text(screen_first + "\n")
        (evidence / "screen-second.txt").write_text(screen_second + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        try:
            if master >= 0:
                os.write(master, b"\x03")
        except OSError:
            pass
        if pid > 0:
            exit_code = reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "passed": error is None and exit_code == 0 and bool(checks) and all(checks.values()),
        "checks": checks,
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
