#!/usr/bin/env python3
"""Prove a Claude skill's session hooks keep its process alive across idle turns."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    log = os.environ.get("BATON_PROBE_LOG")
    if not log:
        return
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(value) + "\n")
        handle.flush()


if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

pid = os.getpid()
session = f"skill-hooks-{pid}"
record({"event": "start", "pid": pid})
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    if value.get("type") != "user":
        continue
    text = ""
    for block in value.get("message", {}).get("content", []):
        if block.get("type") == "text":
            text = block.get("text", "")
            break
    record({"event": "user", "pid": pid, "text": text})
    words = text.split()
    reply = "got " + " ".join(words[:2]) if words else "got nothing"
    send({
        "type": "assistant",
        "session_id": session,
        "message": {"content": [{"type": "text", "text": reply}]},
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": session,
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
record({"event": "exit", "pid": pid})
'''

HOOKS_FRONTMATTER = (
    "hooks:\n  PreToolUse:\n    - matcher: Bash\n      hooks: []\n"
)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def log_entries(log: Path) -> list[dict]:
    if not log.is_file():
        return []
    entries: list[dict] = []
    for line in log.read_text().splitlines():
        try:
            value = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict):
            entries.append(value)
    return entries


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-claude-skill-hooks-")).resolve()
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    empty_home = root / "empty"
    for path in (home, project, claude_home, bin_dir, empty_home):
        path.mkdir(parents=True, exist_ok=True)
    skills = project / ".claude" / "skills"
    for name, frontmatter in [
        ("guard", HOOKS_FRONTMATTER),
        ("plain", ""),
    ]:
        skill = skills / name / "SKILL.md"
        skill.parent.mkdir(parents=True, exist_ok=True)
        skill.write_text(f"---\nname: {name}\n{frontmatter}---\nRun the {name} skill.\n")
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    log = root / "claude-input.log"

    env = os.environ.copy()
    env.update(
        HOME=str(home),
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        CODEX_HOME=str(empty_home),
        OPENCLAUDE_CONFIG_DIR=str(empty_home),
        HERMES_HOME=str(empty_home),
        QWEN_CONFIG_DIR=str(empty_home),
        QWEN_CLI_HOME=str(empty_home),
        QWEN_HOME=str(empty_home),
        DSH_HOME=str(empty_home),
        CURSOR_HOME=str(empty_home),
        GROK_HOME=str(empty_home),
        GEMINI_HOME=str(empty_home),
        XDG_CONFIG_HOME=str(empty_home),
        APPDATA=str(empty_home),
        BATON_PROBE_LOG=str(log),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    missing: list[str] = []
    error = None
    exit_code = None
    evidence = Path(args.evidence_dir) / f"claude-skill-hooks-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        if not wait_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"$guard \r")
        if not wait_screen(
            master, "got /guard", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the guard turn did not complete")
        pump(master, 2.0, transcript)

        os.write(master, b"guard followup \r")
        if not wait_screen(
            master, "got guard followup", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the guard follow-up turn did not complete")
        pump(master, 0.3, transcript)
        (evidence / "screen-guard.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"/new\r")
        pump(master, 1.0, transcript)
        os.write(master, b"$plain \r")
        if not wait_screen(
            master, "got /plain", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the plain turn did not complete")
        pump(master, 2.0, transcript)

        os.write(master, b"plain followup \r")
        if not wait_screen(
            master, "got plain followup", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the plain follow-up turn did not complete")
        pump(master, 0.3, transcript)
        (evidence / "screen-plain.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        entries = log_entries(log)
        users = [entry for entry in entries if entry.get("event") == "user"]
        starts = [entry for entry in entries if entry.get("event") == "start"]

        def user_entry(marker: str) -> dict | None:
            for entry in users:
                if marker in entry.get("text", ""):
                    return entry
            return None

        guard_turn = user_entry("/guard")
        guard_again = user_entry("guard followup")
        plain_turn = user_entry("/plain")
        plain_again = user_entry("plain followup")
        checks["the guard skill turn reached claude"] = guard_turn is not None
        if guard_turn is None:
            missing.append("no /guard user message reached claude")
        checks["the guard follow-up reached claude"] = guard_again is not None
        if guard_again is None:
            missing.append("no guard follow-up user message reached claude")
        checks["the plain skill turn reached claude"] = plain_turn is not None
        if plain_turn is None:
            missing.append("no /plain user message reached claude")
        checks["the plain follow-up reached claude"] = plain_again is not None
        if plain_again is None:
            missing.append("no plain follow-up user message reached claude")
        checks["the hook thread reuses one claude process"] = (
            guard_turn is not None
            and guard_again is not None
            and guard_turn["pid"] == guard_again["pid"]
        )
        if not checks["the hook thread reuses one claude process"]:
            missing.append("the guard follow-up ran in a new claude process")
        checks["the plain thread starts a new process per turn"] = (
            plain_turn is not None
            and plain_again is not None
            and plain_turn["pid"] != plain_again["pid"]
        )
        if not checks["the plain thread starts a new process per turn"]:
            missing.append("the plain follow-up reused a process without session hooks")
        checks["only the hook thread keeps its process"] = len(starts) == 3
        if len(starts) != 3:
            missing.append(f"claude started {len(starts)} processes, expected 3")
    except Exception as exc:  # noqa: BLE001 - report the probe failure as evidence
        error = str(exc)
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        exit_code = reap(pid, 5)
    try:
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        if log.exists():
            (evidence / "claude-input.log").write_text(log.read_text())
        summary = {
            "checks": checks,
            "missing": missing,
            "error": error,
            "exit_code": exit_code,
            "binary": binary_identity(binary),
            "passed": (
                error is None
                and exit_code == 0
                and bool(checks)
                and all(checks.values())
            ),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
