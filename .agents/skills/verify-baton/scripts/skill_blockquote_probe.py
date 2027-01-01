#!/usr/bin/env python3
"""Prove a blockquoted or code skill mention stays literal through submit and steer."""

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

QUOTE_ONLY = "> quoted turn mentions $demo here"
MIXED = "> quoted mix mentions $demo here\n\nnow $demo check the build"
MIXED_PROVIDER = "/demo > quoted mix mentions $demo here\n\nnow check the build"
FENCE_ONLY = "```sh\necho $demo now\n```"
FENCED_MIXED = "Review `echo $demo now` then $demo fenced mixed\n\n```sh\necho $demo now\n```"
FENCED_MIXED_PROVIDER = "/demo Review `echo $demo now` then fenced mixed\n\n```sh\necho $demo now\n```"
STEER = "> quoted steer mentions $demo here"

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


holding = False
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    record(value)
    kind = value.get("type")
    if kind == "control_request":
        send({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": value.get("request_id"),
                "response": {"backgrounded": True},
            },
        })
        continue
    if kind != "user":
        continue
    text = ""
    for block in value.get("message", {}).get("content", []):
        if block.get("type") == "text":
            text = block.get("text", "")
            break
    if "hold the turn" in text:
        holding = True
        send({
            "type": "assistant",
            "session_id": "skill-blockquote-probe",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "tool-1",
                    "name": "Bash",
                    "input": {"command": "sleep 30"},
                }],
            },
        })
        continue
    if "fenced mixed" in text:
        result = "FENCED_MIXED_DONE"
        holding = False
    elif "```" in text:
        result = "FENCE_DONE"
        holding = False
    elif "check the build" in text:
        result = "MIXED_DONE"
        holding = False
    elif "quoted turn" in text:
        result = "QUOTE_DONE"
    elif holding:
        result = "STEER_DONE"
        holding = False
    else:
        result = "OTHER_DONE"
    send({
        "type": "result",
        "subtype": "success",
        "result": result,
        "session_id": "skill-blockquote-probe",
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

    root = Path(tempfile.mkdtemp(prefix="baton-skill-blockquote-"))
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_home, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    skill = project / ".claude" / "skills" / "demo" / "SKILL.md"
    skill.parent.mkdir(parents=True, exist_ok=True)
    skill.write_text("---\nname: demo\n---\nRun the demo skill.\n")
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    log = root / "claude-input.log"

    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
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
    evidence = Path(args.evidence_dir) / f"skill-blockquote-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, QUOTE_ONLY.encode() + b"\r")
        if not wait_for_screen(
            master, "QUOTE_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the quote-only turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["quote-only prompt stays literal"] = texts == [QUOTE_ONLY]
        if not checks["quote-only prompt stays literal"]:
            missing.append(f"quote-only provider prompts were {texts!r}")
        (evidence / "screen-quote-only.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x1b[200~" + MIXED.encode() + b"\x1b[201~")
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "MIXED_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the mixed turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["mixed prompt dispatches the real mention"] = texts[1:] == [MIXED_PROVIDER]
        if not checks["mixed prompt dispatches the real mention"]:
            missing.append(f"mixed provider prompts were {texts[1:]!r}")
        (evidence / "screen-mixed.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x1b[200~" + FENCE_ONLY.encode() + b"\x1b[201~")
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "FENCE_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the fenced-code turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["fenced code prompt stays literal"] = texts[2:] == [FENCE_ONLY]
        if not checks["fenced code prompt stays literal"]:
            missing.append(f"fenced-code provider prompts were {texts[2:]!r}")
        (evidence / "screen-fence-only.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x1b[200~" + FENCED_MIXED.encode() + b"\x1b[201~")
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "FENCED_MIXED_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the fenced mixed turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["fenced code stays literal while a prose mention dispatches"] = texts[
            3:
        ] == [FENCED_MIXED_PROVIDER]
        if not checks["fenced code stays literal while a prose mention dispatches"]:
            missing.append(f"fenced mixed provider prompts were {texts[3:]!r}")
        (evidence / "screen-fenced-mixed.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"hold the turn\r")
        if not wait_for_screen(
            master, "Bash  sleep 30", 12.0, transcript, args.width, args.height
        ):
            raise RuntimeError("the holding turn did not show its tool row")
        os.write(master, STEER.encode() + b"\r")
        if not wait_for_screen(
            master, "STEER_DONE", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("the steered turn did not complete")
        pump(master, 0.3, transcript)
        texts = logged_user_texts(log)
        checks["steer prompt stays literal"] = texts[4:] == ["hold the turn", STEER]
        if not checks["steer prompt stays literal"]:
            missing.append(f"steer provider prompts were {texts[4:]!r}")
        (evidence / "screen-steer.txt").write_text(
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
