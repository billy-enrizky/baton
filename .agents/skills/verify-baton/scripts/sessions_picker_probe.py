#!/usr/bin/env python3
"""Prove /sessions imports Claude, Cursor, Grok, Antigravity, and OpenCode sessions."""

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
from tui_probe import Screen, pump, reap, set_size  # noqa: E402


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-sessions-"))
    home = root / "home"
    claude = root / "claude"
    cursor = root / "cursor"
    grok = root / "grok"
    workdir = root / "project"
    home.mkdir()
    (claude / "projects" / "probe").mkdir(parents=True)
    workdir.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=workdir, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=workdir, check=True)
    (workdir / "README.md").write_text("# sessions probe\n")
    subprocess.run(["git", "add", "."], cwd=workdir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=workdir, check=True)
    (home / "config.json").write_text(json.dumps({"defaultProvider": "claude"}) + "\n")
    records = [
        {
            "type": "user",
            "sessionId": "probe-session-1",
            "cwd": str(workdir),
            "timestamp": "2026-12-01T09:00:00.000Z",
            "aiTitle": "resume me from the picker",
            "message": {"role": "user", "content": "first probe prompt"},
        },
        {
            "type": "assistant",
            "sessionId": "probe-session-1",
            "cwd": str(workdir),
            "timestamp": "2026-12-01T09:00:01.000Z",
            "message": {"role": "assistant", "content": "probe reply text"},
        },
    ]
    (claude / "projects" / "probe" / "probe-session-1.jsonl").write_text(
        "".join(json.dumps(record) + "\n" for record in records)
    )
    cursor_session = "probe-cursor-session"
    cursor_transcript = (
        cursor
        / "projects"
        / "probe"
        / "agent-transcripts"
        / cursor_session
        / f"{cursor_session}.jsonl"
    )
    cursor_transcript.parent.mkdir(parents=True)
    cursor_records = [
        {
            "role": "user",
            "message": {
                "content": [
                    {
                        "type": "text",
                        "text": "<user_query>\ncursor probe prompt\n</user_query>",
                    }
                ]
            },
        },
        {
            "role": "assistant",
            "message": {
                "content": [
                    {
                        "type": "tool_use",
                        "name": "Shell",
                        "input": {"working_directory": str(workdir)},
                    },
                    {"type": "text", "text": "cursor probe reply"},
                ]
            },
        },
        {"type": "turn_ended", "status": "success"},
    ]
    cursor_transcript.write_text(
        "".join(json.dumps(record) + "\n" for record in cursor_records)
    )
    cursor_meta = cursor / "chats" / "probe" / cursor_session / "meta.json"
    cursor_meta.parent.mkdir(parents=True)
    cursor_meta.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "createdAtMs": 1795179488559,
                "updatedAtMs": 1795179501308,
                "hasConversation": True,
                "cwd": str(workdir),
            }
        )
        + "\n"
    )
    grok_session = "probe-grok-session"
    grok_dir = grok / "sessions" / "probe" / grok_session
    grok_dir.mkdir(parents=True)
    grok_time = "2026-12-01T11:00:00.000Z"
    (grok_dir / "summary.json").write_text(
        json.dumps(
            {
                "info": {"id": grok_session, "cwd": str(workdir)},
                "session_summary": "grok probe prompt",
                "generated_title": "grok probe prompt",
                "created_at": grok_time,
                "updated_at": grok_time,
                "last_active_at": grok_time,
                "current_model_id": "grok-4.6",
                "num_messages": 2,
                "num_chat_messages": 2,
            }
        )
        + "\n"
    )
    grok_micros = 1796108400000000
    (grok_dir / "updates.jsonl").write_text(
        "".join(
            json.dumps(record) + "\n"
            for record in [
                {
                    "timestamp_us": grok_micros,
                    "params": {
                        "update": {
                            "sessionUpdate": "user_message_chunk",
                            "content": {"type": "text", "text": "grok probe prompt"},
                        }
                    },
                },
                {
                    "timestamp_us": grok_micros + 1,
                    "params": {
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "grok probe reply"},
                        }
                    },
                },
                {
                    "timestamp_us": grok_micros + 2,
                    "params": {"update": {"sessionUpdate": "turn_completed"}},
                },
            ]
        )
    )
    gemini = root / "gemini"
    agy_session = "probe-antigravity-session"
    agy_logs = (
        gemini
        / "antigravity-cli"
        / "brain"
        / agy_session
        / ".system_generated"
        / "logs"
    )
    agy_logs.mkdir(parents=True)
    (agy_logs / "transcript.jsonl").write_text(
        "".join(
            json.dumps(record) + "\n"
            for record in [
                {
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "created_at": "2026-12-01T12:00:00.000Z",
                    "content": "<USER_REQUEST>\nantigravity probe prompt\n</USER_REQUEST>",
                },
                {
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "created_at": "2026-12-01T12:00:01.000Z",
                    "content": "antigravity probe reply",
                    "model": "gemini-4-neon-high",
                },
            ]
        )
    )
    (gemini / "antigravity-cli" / "history.jsonl").write_text(
        json.dumps(
            {
                "conversationId": agy_session,
                "workspace": str(workdir),
                "display": "antigravity probe prompt",
                "timestamp": 1796108400000,
            }
        )
        + "\n"
    )
    agy_ide_session = "probe-antigravity-ide-session"
    agy_ide_logs = (
        gemini
        / "antigravity-ide"
        / "brain"
        / agy_ide_session
        / ".system_generated"
        / "logs"
    )
    agy_ide_logs.mkdir(parents=True)
    (agy_ide_logs / "transcript.jsonl").write_text(
        "".join(
            json.dumps(record) + "\n"
            for record in [
                {
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "created_at": "2026-12-01T11:59:00.000Z",
                    "content": "<USER_REQUEST>\nantigravity ide prompt\n</USER_REQUEST>",
                },
                {
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "created_at": "2026-12-01T11:59:01.000Z",
                    "content": "antigravity ide reply",
                    "model": "gemini-4-neon-high",
                },
            ]
        )
    )
    (gemini / "antigravity-ide" / "history.jsonl").write_text(
        json.dumps(
            {
                "conversationId": agy_ide_session,
                "workspace": str(workdir),
                "display": "antigravity ide prompt",
                "timestamp": 1796108300000,
            }
        )
        + "\n"
    )
    os.utime(agy_logs / "transcript.jsonl", (1796108400, 1796108400))
    os.utime(agy_ide_logs / "transcript.jsonl", (1796108300, 1796108300))
    fake_opencode = root / "opencode"
    fake_opencode.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = "db" ]; then\n'
        "cat <<'JSON'\n"
        + json.dumps(
            [
                {
                    "id": "ses_probe",
                    "title": "opencode probe session",
                    "directory": str(workdir),
                    "model": json.dumps({"id": "big-pickle"}),
                    "time_updated": 1700000000000,
                }
            ]
        )
        + "\nJSON\n"
        "else\n"
        "cat <<'JSON'\n"
        + json.dumps(
            {
                "info": {
                    "title": "opencode probe session",
                    "directory": str(workdir),
                    "model": {"id": "big-pickle"},
                },
                "messages": [
                    {
                        "info": {"role": "user", "time": {"created": 1700000000000}},
                        "parts": [{"type": "text", "text": "opencode prompt"}],
                    },
                    {
                        "info": {"role": "assistant", "time": {"created": 1700000001000}},
                        "parts": [{"type": "text", "text": "opencode reply"}],
                    },
                ],
            }
        )
        + "\nJSON\n"
        "fi\n"
    )
    fake_opencode.chmod(0o755)

    evidence = Path(args.evidence_dir) / f"sessions-picker-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude)
        env["CODEX_HOME"] = str(root / "codex-empty")
        env["BATON_OPENCODE_BIN"] = str(fake_opencode)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["GEMINI_HOME"] = str(gemini)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--cursor-home",
                str(cursor),
                "--grok-home",
                str(grok),
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks = []

    def type_text(text: str) -> None:
        for ch in text:
            os.write(master, ch.encode())
            pump(master, 0.02, transcript)

    def import_enter(expect: str) -> None:
        # The view-change guard can drop the first Enter right after a picker
        # appears. Wait briefly for the import, then press again.
        os.write(master, b"\r")
        if wait_for_screen(master, expect, 2.0, transcript, args.width, args.height):
            return
        os.write(master, b"\r")

    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_text("/resume")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("resume alias opens the browser", wait_for_screen(master, "Sessions:", args.timeout, transcript, args.width, args.height)))
        checks.append(("resume alias names the directory filter", wait_for_screen(master, "directory: [this directory]", args.timeout, transcript, args.width, args.height)))
        checks.append(("resume alias names the status filter", wait_for_screen(master, "status: [active]", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b[C")
        checks.append(("right switches the directory to all", wait_for_screen(master, "[all]", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b[D")
        checks.append(("left restores this directory", wait_for_screen(master, "[this directory]", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\t")
        os.write(master, b"\x1b[C")
        checks.append(("right switches the status to archived", wait_for_screen(master, "[archived]", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b[D")
        checks.append(("left restores active status", wait_for_screen(master, "[active]", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"i")
        checks.append(("resume alias i lists the session", wait_for_screen(master, "resume me from the picker", args.timeout, transcript, args.width, args.height)))
        checks.append(("resume alias i names its actions", wait_for_screen(master, "enter import and open, esc close", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_text("/sessions")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("sessions opens the browser", wait_for_screen(master, "Sessions:", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"i")
        checks.append(("picker lists the session", wait_for_screen(master, "resume me from the picker", args.timeout, transcript, args.width, args.height)))
        checks.append(("picker lists all six sessions", wait_for_screen(master, "Sessions: 6", args.timeout, transcript, args.width, args.height)))
        checks.append(("picker names its actions", wait_for_screen(master, "enter import and open, esc close", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_text("/sessions claude")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("claude scan has one session", wait_for_screen(master, "Sessions: 1", args.timeout, transcript, args.width, args.height)))
        import_enter("imported claude")
        checks.append(("import notice", wait_for_screen(master, "imported claude", args.timeout, transcript, args.width, args.height)))
        checks.append(("thread opened with its transcript", wait_for_screen(master, "first probe prompt", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions opencode")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("opencode picker lists the session", wait_for_screen(master, "opencode probe session", args.timeout, transcript, args.width, args.height)))
        import_enter("imported opencode")
        checks.append(("opencode import notice", wait_for_screen(master, "imported opencode", args.timeout, transcript, args.width, args.height)))
        checks.append(("opencode transcript", wait_for_screen(master, "opencode prompt", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions cursor")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("cursor picker lists the session", wait_for_screen(master, "cursor probe prompt", args.timeout, transcript, args.width, args.height)))
        import_enter("imported cursor")
        checks.append(("cursor import notice", wait_for_screen(master, "imported cursor", args.timeout, transcript, args.width, args.height)))
        checks.append(("cursor transcript", wait_for_screen(master, "cursor probe reply", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions grok")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("grok picker lists the session", wait_for_screen(master, "grok probe prompt", args.timeout, transcript, args.width, args.height)))
        import_enter("imported grok")
        checks.append(("grok import notice", wait_for_screen(master, "imported grok", args.timeout, transcript, args.width, args.height)))
        checks.append(("grok transcript", wait_for_screen(master, "grok probe reply", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions antigravity")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("antigravity picker lists both roots", wait_for_screen(master, "Sessions: 2", args.timeout, transcript, args.width, args.height)))
        checks.append(("antigravity picker lists the session", wait_for_screen(master, "antigravity probe prompt", args.timeout, transcript, args.width, args.height)))
        checks.append(("antigravity ide row", wait_for_screen(master, "antigravity ide prompt", args.timeout, transcript, args.width, args.height)))
        import_enter("imported antigravity")
        checks.append(("antigravity import notice", wait_for_screen(master, "imported antigravity", args.timeout, transcript, args.width, args.height)))
        checks.append(("antigravity transcript", wait_for_screen(master, "antigravity probe reply", args.timeout, transcript, args.width, args.height)))

        type_text("/archive")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("archive the open session", wait_for_screen(master, "archived ", args.timeout, transcript, args.width, args.height)))
        type_text("/resume")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("stored browser opens after import", wait_for_screen(master, "Sessions:", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\t")
        os.write(master, b"\x1b[C")
        checks.append(("archived browser lists the session", wait_for_screen(master, "antigravity probe prompt", args.timeout, transcript, args.width, args.height)))
        import_enter("opened antigravity probe prompt, unarchived")
        checks.append(("archived session restores", wait_for_screen(master, "opened antigravity probe prompt, unarchived", args.timeout, transcript, args.width, args.height)))
        checks.append(("restored transcript", wait_for_screen(master, "antigravity probe reply", args.timeout, transcript, args.width, args.height)))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    summary = {name: ok for name, ok in checks}
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "sessions-picker-probe-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
