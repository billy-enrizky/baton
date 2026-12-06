#!/usr/bin/env python3
"""Prove /sessions imports Claude, Cursor, and OpenCode sessions and opens them."""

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
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [str(binary), "--cursor-home", str(cursor)],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks = []

    def type_text(text: str) -> None:
        for ch in text:
            os.write(master, ch.encode())
            pump(master, 0.02, transcript)

    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_text("/sessions")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("picker lists the session", wait_for_screen(master, "resume me from the picker", args.timeout, transcript, args.width, args.height)))
        checks.append(("picker lists all three providers", wait_for_screen(master, "sessions (3)", args.timeout, transcript, args.width, args.height)))
        checks.append(("picker names its actions", wait_for_screen(master, "enter import and open | esc close", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_text("/sessions claude")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("claude scan has one session", wait_for_screen(master, "sessions (1)", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\r")
        checks.append(("import notice", wait_for_screen(master, "imported claude", args.timeout, transcript, args.width, args.height)))
        checks.append(("thread opened with its transcript", wait_for_screen(master, "first probe prompt", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions opencode")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("opencode picker lists the session", wait_for_screen(master, "opencode probe session", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\r")
        checks.append(("opencode import notice", wait_for_screen(master, "imported opencode", args.timeout, transcript, args.width, args.height)))
        checks.append(("opencode transcript", wait_for_screen(master, "opencode prompt", args.timeout, transcript, args.width, args.height)))

        type_text("/sessions cursor")
        time.sleep(0.3)
        os.write(master, b"\r")
        checks.append(("cursor picker lists the session", wait_for_screen(master, "cursor probe prompt", args.timeout, transcript, args.width, args.height)))
        os.write(master, b"\r")
        checks.append(("cursor import notice", wait_for_screen(master, "imported cursor", args.timeout, transcript, args.width, args.height)))
        checks.append(("cursor transcript", wait_for_screen(master, "cursor probe reply", args.timeout, transcript, args.width, args.height)))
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
