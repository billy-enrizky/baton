#!/usr/bin/env python3
"""Prove ACP compaction reports reach the transcript as compact tool rows.

The fake agent reports a standard in-progress compaction, holds until the
running row is on screen, completes it, sends a summary chunk that must not
join the reply, sends OpenCode's session_info_update marker for a hidden
multi-line defect and an aborted compaction, then fails a standard compaction
with an error reason. The second prompt streams a reply, compacts and ends the
turn: the reply was closed by the compact row and must be stored and rendered
once. The third prompt sends a failed compaction report and then a JSON-RPC
error reply: the failed row must still reach the transcript before the turn
fails. The probe checks the live running row, the exact persisted tool rows,
the final replies, and that no summary or defect trace leaks.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


EXPECTED_FIRST_TOOL_ROWS = [
    "✓ compact context compacted",
    "✗ compact failed",
    "✗ compact cancelled",
    "✗ compact failed: quota exceeded",
]
EXPECTED_SECOND_TOOL_ROWS = ["✓ compact context compacted"]
DEFECT_MARKERS = ("defect trace", "stack trace")
SUMMARY_MARKER = "SUMMARY_MARKER"
BOUNDARY_REPLY = "early reply"

FAKE_AGENT = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

release_running = os.environ["COMPACT_RELEASE_RUNNING"]
ready_finish = os.environ["COMPACT_READY_FINISH"]
release_finish = os.environ["COMPACT_RELEASE_FINISH"]
prompt_seen = os.environ["COMPACT_PROMPT_SEEN"]
prompt2_seen = os.environ["COMPACT_PROMPT2_SEEN"]
release_boundary = os.environ["COMPACT_RELEASE_BOUNDARY"]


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
        prompts += 1
        if prompts == 1:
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
        elif prompts == 2:
            update({
                "sessionUpdate": "agent_message_chunk",
                "messageId": "m9",
                "content": {"type": "text", "text": "early reply"},
            })
            update({
                "sessionUpdate": "compaction_update",
                "compactionId": "c9",
                "status": "in_progress",
            })
            update({
                "sessionUpdate": "compaction_update",
                "compactionId": "c9",
                "status": "completed",
            })
            mark(prompt2_seen, True)
            wait_for(release_boundary)
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        else:
            update({
                "sessionUpdate": "compaction_update",
                "compactionId": "c10",
                "status": "failed",
                "error": "compaction turn failed",
            })
            send({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32000, "message": "agent failed"},
            })
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def frame_peak(transcript: bytes | bytearray, width: int, height: int, needle: str) -> int:
    """Replay every completed redraw frame and return the highest count of
    `needle` on any of them.

    Sampling only the screen after a pump misses a duplicate that lasts one
    frame and is overwritten before the next sample. Each redraw starts with
    the hide-cursor sequence and ends with the SGR reset."""
    text = bytes(transcript).decode("utf-8", "replace")
    parts = text.split("\x1b[?25l")
    screen = Screen(width, height)
    peak = 0
    if parts:
        screen.feed(parts[0])
    for part in parts[1:]:
        screen.feed(part)
        if not part.endswith("\x1b[0m"):
            continue
        peak = max(peak, "\n".join(screen.lines()).count(needle))
    return peak


def check_frame_peak_selftest() -> None:
    """A 1 -> 2 -> 1 blip on one frame must be detected as a peak of 2."""
    frames = [
        "\x1b[2J\x1b[Hearly reply",
        "\x1b[2J\x1b[Hearly reply\r\nearly reply",
        "\x1b[2J\x1b[Hearly reply",
    ]
    transcript = "".join(f"\x1b[?25l{frame}\x1b[0m" for frame in frames).encode()
    peak = frame_peak(transcript, 80, 12, "early reply")
    if peak != 2:
        raise RuntimeError(f"frame peak self-test expected 2, saw {peak}")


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


def rows_for_turn(
    home: Path, thread_id: str, turn: int, role: str
) -> list[str]:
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
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    check_frame_peak_selftest()
    binary = Path(args.binary).expanduser().resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-acp-compaction-"))
    home = root / "home"
    user_home = root / "user-home"
    workdir = root / "work"
    home.mkdir()
    user_home.mkdir()
    workdir.mkdir()
    agent = home / "fake_compaction_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    release_running = root / "release_running.go"
    ready_finish = root / "ready_finish.seen"
    release_finish = root / "release_finish.go"
    prompt_seen = root / "prompt.seen"
    prompt2_seen = root / "prompt2.seen"
    release_boundary = root / "release_boundary.go"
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
                            "COMPACT_PROMPT2_SEEN": str(prompt2_seen),
                            "COMPACT_RELEASE_BOUNDARY": str(release_boundary),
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
        env["HOME"] = str(user_home)
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["XDG_CONFIG_HOME"] = str(user_home / ".config")
        env["XDG_DATA_HOME"] = str(user_home / ".local" / "share")
        env["CODEX_HOME"] = str(user_home / ".codex")
        env["CLAUDE_CONFIG_DIR"] = str(user_home / ".claude")
        env["OPENCLAUDE_CONFIG_DIR"] = str(user_home / ".openclaude")
        env["CURSOR_HOME"] = str(user_home / ".cursor")
        env["GROK_HOME"] = str(user_home / ".grok")
        env["GEMINI_HOME"] = str(user_home / ".gemini")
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
    boundary_screen = ""
    error_screen = ""
    boundary_frame_peak = 0
    exit_code = None
    thread_id = ""
    first_tool_rows: list[str] = []
    first_assistant_rows: list[str] = []
    second_tool_rows: list[str] = []
    second_assistant_rows: list[str] = []
    third_tool_rows: list[str] = []
    third_assistant_rows: list[str] = []
    third_phase = ""

    def send_prompt(text: str) -> None:
        for character in text:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")

    try:
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if "Ask anything" in screen_text(transcript, args.width, args.height):
                break
        else:
            raise RuntimeError("the TUI did not show the composer")

        send_prompt("run compaction")

        deadline = time.time() + args.timeout
        while time.time() < deadline and not prompt_seen.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not prompt_seen.exists():
            raise RuntimeError("the fake agent never saw the prompt")
        thread_id = only_thread_id(home)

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
        first_tool_rows = rows_for_turn(home, thread_id, 1, "tool")
        first_assistant_rows = rows_for_turn(home, thread_id, 1, "assistant")

        send_prompt("compact after reply")
        deadline = time.time() + args.timeout
        while time.time() < deadline and not prompt2_seen.exists():
            pump(master, 0.05, transcript)
            time.sleep(0.02)
        if not prompt2_seen.exists():
            raise RuntimeError("the fake agent never saw the second prompt")

        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            screen = screen_text(transcript, args.width, args.height)
            if BOUNDARY_REPLY in screen and screen.count("context compacted") >= 2:
                break
            time.sleep(0.02)
        else:
            raise RuntimeError("the second compaction row never rendered")
        release_boundary.write_text("go\n")

        deadline = time.time() + args.timeout
        boundary_peak = 0

        def sample_boundary_peak() -> None:
            nonlocal boundary_peak
            boundary_peak = max(
                boundary_peak,
                frame_peak(transcript, args.width, args.height, BOUNDARY_REPLY),
            )

        while time.time() < deadline:
            pump(master, 0.02, transcript)
            sample_boundary_peak()
            if rows_for_turn(home, thread_id, 2, "assistant"):
                break
            time.sleep(0.01)
        else:
            raise RuntimeError("the second turn never stored its reply")
        pump(master, 0.5, transcript)
        sample_boundary_peak()
        for _ in range(60):
            pump(master, 0.02, transcript)
            sample_boundary_peak()
        boundary_frame_peak = boundary_peak
        boundary_screen = screen_text(transcript, args.width, args.height)
        second_tool_rows = rows_for_turn(home, thread_id, 2, "tool")
        second_assistant_rows = rows_for_turn(home, thread_id, 2, "assistant")

        send_prompt("fail after compaction")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            third_phase = turn_phase(home, thread_id, 3)
            if third_phase in {"failed", "completed", "interrupted", "unverified"}:
                break
            time.sleep(0.02)
        if not third_phase:
            raise RuntimeError("the third turn never settled")
        pump(master, 0.4, transcript)
        error_screen = screen_text(transcript, args.width, args.height)
        third_tool_rows = rows_for_turn(home, thread_id, 3, "tool")
        third_assistant_rows = rows_for_turn(home, thread_id, 3, "assistant")
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        (evidence / "mid-screen.txt").write_text(mid_screen + "\n")
        (evidence / "boundary-screen.txt").write_text(boundary_screen + "\n")
        (evidence / "error-screen.txt").write_text(error_screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        exit_code = reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)

    visible = final_screen + "\n" + boundary_screen + "\n" + error_screen
    stored = (
        first_tool_rows
        + first_assistant_rows
        + second_tool_rows
        + second_assistant_rows
        + third_tool_rows
        + third_assistant_rows
    )
    checks = {
        "running compaction row shows on screen": running_row_seen,
        "completed compaction row renders": "context compacted" in final_screen,
        "failed compaction row keeps its reason": "failed: quota exceeded"
        in final_screen,
        "aborted compaction row renders cancelled": "cancelled" in final_screen,
        "first turn stores the exact compact rows": first_tool_rows
        == EXPECTED_FIRST_TOOL_ROWS,
        "second turn stores its compact row": second_tool_rows
        == EXPECTED_SECOND_TOOL_ROWS,
        "first turn stores only the final reply": first_assistant_rows
        == ["final reply"],
        "the reply closed by a compaction row is stored once": second_assistant_rows
        == [BOUNDARY_REPLY],
        "the closed reply renders once": boundary_screen.count(BOUNDARY_REPLY) == 1
        and boundary_frame_peak == 1,
        "first turn renders the final reply": "final reply" in final_screen,
        "third turn stores the failed compact row before its prompt error": third_tool_rows
        == ["✗ compact failed: compaction turn failed"],
        "third turn stores no assistant reply": third_assistant_rows == [],
        "third turn fails after emitting its compact row": third_phase == "failed",
        "third turn renders the failed compact row": "failed: compaction turn failed"
        in error_screen,
        "neither defect marker reaches the screen": not any(
            marker in visible for marker in DEFECT_MARKERS
        ),
        "neither defect marker is stored": not any(
            marker in row for marker in DEFECT_MARKERS for row in stored
        ),
        "the summary chunk never reaches the screen": SUMMARY_MARKER not in visible,
        "the summary chunk is never stored": not any(
            SUMMARY_MARKER in row for row in stored
        ),
    }
    summary = {
        "passed": error is None and exit_code == 0 and all(checks.values()),
        "checks": checks,
        "running_row_seen": running_row_seen,
        "first_tool_rows": first_tool_rows,
        "first_assistant_rows": first_assistant_rows,
        "second_tool_rows": second_tool_rows,
        "second_assistant_rows": second_assistant_rows,
        "third_tool_rows": third_tool_rows,
        "third_assistant_rows": third_assistant_rows,
        "third_phase": third_phase,
        "boundary_frame_peak": boundary_frame_peak,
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
