#!/usr/bin/env python3
"""Prove Claude skill frontmatter hides agent-only skills and annotates manual skills."""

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

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)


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


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    record(value)
    if value.get("type") != "user":
        continue
    text = ""
    for block in value.get("message", {}).get("content", []):
        if block.get("type") == "text":
            text = block.get("text", "")
            break
    if "hidden case" in text:
        result = "HIDDEN_CASE_DONE"
    elif "manual case" in text:
        result = "MANUAL_CASE_DONE"
    elif "trail case" in text:
        result = "TRAIL_CASE_DONE"
    else:
        result = "OTHER_DONE"
    send({
        "type": "result",
        "subtype": "success",
        "result": result,
        "session_id": "skill-frontmatter-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
'''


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


def logged_user_texts(log: Path) -> list[str]:
    if not log.is_file():
        return []
    texts: list[str] = []
    for line in log.read_text().splitlines():
        try:
            value = json.loads(line)
        except json.JSONDecodeError:
            continue
        if value.get("type") != "user":
            continue
        for block in value.get("message", {}).get("content", []):
            if block.get("type") == "text":
                texts.append(block.get("text", ""))
                break
    return texts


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

    root = Path(tempfile.mkdtemp(prefix="baton-skill-frontmatter-")).resolve()
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    empty_home = root / "empty"
    for path in (home, project, claude_home, bin_dir, empty_home):
        path.mkdir(parents=True, exist_ok=True)
    skills = project / ".claude" / "skills"
    for name, frontmatter in [
        ("hidden", "user-invocable: false # hide"),
        ("quoted-agent", "'user-invocable': false"),
        ("only", "disable-model-invocation: yes"),
        ("plain", "description: Plain helper"),
        ("quoted", '"description": "Quoted #1"'),
    ]:
        skill = skills / name / "SKILL.md"
        skill.parent.mkdir(parents=True, exist_ok=True)
        skill.write_text(f"---\nname: {name}\n{frontmatter}\n---\nRun the {name} skill.\n")
    only_path = skills / "only" / "SKILL.md"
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
    exit_code = None
    error = None
    passed = False
    evidence = Path(args.evidence_dir) / f"skill-frontmatter-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"/skills\r")
        if not wait_for_screen(
            master, "Skills:", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the skills picker did not open")
        pump(master, 0.3, transcript)
        screen = screen_text(transcript, args.width, args.height)
        checks["agent-only skill is hidden from /skills"] = "hidden (claude, project)" not in screen
        if not checks["agent-only skill is hidden from /skills"]:
            missing.append("the user-invocable false skill is still listed in the picker")
        checks["manual skill stays in /skills"] = "only (claude, project)" in screen
        if not checks["manual skill stays in /skills"]:
            missing.append("the disable-model-invocation skill is missing from the picker")
        checks["plain skill stays in /skills"] = "plain (claude, project)" in screen
        if not checks["plain skill stays in /skills"]:
            missing.append("the plain skill is missing from the picker")
        checks["quoted user-invocable key hides the skill from /skills"] = (
            "quoted-agent (claude, project)" not in screen
        )
        if not checks["quoted user-invocable key hides the skill from /skills"]:
            missing.append("the quoted user-invocable false skill is still listed in the picker")
        checks["quoted description key shows its description in /skills"] = (
            "quoted (claude, project)" in screen and "Quoted #1" in screen
        )
        if not checks["quoted description key shows its description in /skills"]:
            missing.append("the quoted description skill is missing its description in the picker")
        (evidence / "screen-skills-picker.txt").write_text(screen + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.4, transcript)
        os.write(master, b"$hidden $quoted-agent hidden case\r")
        if not wait_for_screen(
            master, "HIDDEN_CASE_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the hidden-case turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["agent-only skill mention stays literal"] = texts == [
            "$hidden $quoted-agent hidden case"
        ]
        if not checks["agent-only skill mention stays literal"]:
            missing.append(f"hidden-case provider prompts were {texts!r}")
        (evidence / "screen-hidden-case.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"first $only then $plain manual case\r")
        if not wait_for_screen(
            master, "MANUAL_CASE_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the manual-case turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        expected = (
            f"/plain first /only [The user invoked this skill. "
            f"Follow the instructions at: {only_path}] then manual case"
        )
        checks["earlier manual mention names its instructions file"] = (
            len(texts) == 2 and texts[-1] == expected
        )
        if not checks["earlier manual mention names its instructions file"]:
            missing.append(f"manual-case provider prompts were {texts!r}; expected {expected!r}")
        (evidence / "screen-manual-case.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"please $only trail case\r")
        if not wait_for_screen(
            master, "TRAIL_CASE_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the trail-case turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["trailing manual skill dispatches without an annotation"] = (
            len(texts) == 3 and texts[-1] == "/only please trail case"
        )
        if not checks["trailing manual skill dispatches without an annotation"]:
            missing.append(f"trail-case provider prompts were {texts!r}")
        (evidence / "screen-trail-case.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = not missing
        if missing:
            error = f"missing checks: {missing}"
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if passed else b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        if log.is_file():
            shutil.copyfile(log, evidence / "claude-input.log")
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "checks": checks,
            "missing": missing,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
