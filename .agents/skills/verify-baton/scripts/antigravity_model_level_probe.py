#!/usr/bin/env python3
"""Prove a leveled Antigravity model writes its thinking level."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys

LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "frames.jsonl")

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

def update(value):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "level-session", "update": value}})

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {
            "sessionId": "level-session",
            "configOptions": [
                {
                    "id": "model",
                    "name": "Model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        {"value": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)"},
                        {"value": "gemini-4-neon-medium", "name": "Gemini 4 Neon (Medium)"},
                        {"value": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)"},
                        {"value": "gemini-4-neon-xhigh", "name": "Gemini 4 Neon (XHigh)"}
                    ]
                },
                {
                    "id": "thinking_level",
                    "name": "Thinking Level",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "high",
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "medium", "name": "Medium"},
                        {"value": "high", "name": "High"},
                        {"value": "xhigh", "name": "XHigh"}
                    ]
                }
            ]
        }})
    elif method in {"session/resume", "session/load", "session/set_model", "session/set_mode"}:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/set_config_option":
        with open(LOG, "a") as handle:
            handle.write(json.dumps(frame.get("params", {})) + "\n")
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LEVEL_DONE"}})
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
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


def read_frames(path: Path) -> list[dict]:
    frames: list[dict] = []
    if path.exists():
        for line in path.read_text().splitlines():
            try:
                frames.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return frames


def run_configured_turn(
    binary: Path,
    env: dict[str, str],
    workdir: Path,
    width: int,
    height: int,
    frames_path: Path,
    model_arg: str | None,
    expected_family: str,
    expected_level: str,
) -> tuple[list[tuple[str, bool]], bytearray, list[dict]]:
    frames_path.unlink(missing_ok=True)
    argv = [str(binary)]
    if model_arg:
        argv.extend(["-p", "antigravity", "-m", model_arg])
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(argv[0], argv, env)
    set_size(master, width, height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            (
                "configured composer",
                wait_for_screen(master, "Ask anything", 20, transcript, width, height),
            )
        )
        os.write(master, b"hi\r")
        checks.append(
            (
                "configured turn done",
                wait_for_screen(master, "LEVEL_DONE", 20, transcript, width, height),
            )
        )
        frames = read_frames(frames_path)
        checks.append(
            (
                "configured model family frame",
                any(
                    frame.get("configId") == "model"
                    and frame.get("value") == expected_family
                    for frame in frames
                ),
            )
        )
        checks.append(
            (
                "configured thinking level frame",
                any(
                    frame.get("configId") == "thinking_level"
                    and frame.get("value") == expected_level
                    for frame in frames
                ),
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    return checks, transcript, read_frames(frames_path)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-agy-level-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    gemini_empty = root / "gemini-empty"
    for path in (home, workdir, bin_dir, gemini_empty):
        path.mkdir()
    agy = bin_dir / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    frames_path = bin_dir / "frames.jsonl"
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_TEST_NO_AUTO_IMPORT="1",
        GEMINI_HOME=str(gemini_empty),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            (
                "composer",
                wait_for_screen(master, "Ask anything", 20, transcript, args.width, args.height),
            )
        )
        os.write(master, b"/model\r")
        checks.append(
            (
                "harness picker",
                wait_for_screen(
                    master,
                    "Model: choose a harness",
                    20,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        # The one-second view-transition guard drops the Enter that would
        # confirm the view it just opened. A different key ends it.
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\x1b[A")
        pump(master, 1.1, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "model picker",
                wait_for_screen(
                    master,
                    "type to filter",
                    20,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "model catalog",
                wait_for_screen(
                    master,
                    "gemini-4-neon-high",
                    20,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"xhigh")
        pump(master, 1.1, transcript)
        os.write(master, b"\r")
        picked = wait_for_screen(
            master,
            "single thread, antigravity/gemini-4-neon-xhigh",
            6,
            transcript,
            args.width,
            args.height,
        )
        if not picked:
            os.write(master, b"\r")
            picked = wait_for_screen(
                master,
                "single thread, antigravity/gemini-4-neon-xhigh",
                6,
                transcript,
                args.width,
                args.height,
            )
        checks.append(("picked model shown", picked))
        os.write(master, b"hi\r")
        checks.append(
            (
                "turn done",
                wait_for_screen(master, "LEVEL_DONE", 20, transcript, args.width, args.height),
            )
        )
        frames = read_frames(frames_path)
        checks.append(
            (
                "model family frame",
                any(
                    frame.get("configId") == "model"
                    and frame.get("value") == "gemini-4-neon"
                    for frame in frames
                ),
            )
        )
        checks.append(
            (
                "thinking level frame",
                any(
                    frame.get("configId") == "thinking_level"
                    and frame.get("value") == "xhigh"
                    for frame in frames
                ),
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    gemini_configured = root / "gemini-configured"
    (gemini_configured / "antigravity-cli").mkdir(parents=True)
    (gemini_configured / "antigravity-cli" / "settings.json").write_text(
        json.dumps({"model": "gemini-4-neon-xhigh"}) + "\n"
    )
    configured_env = env.copy()
    configured_env["GEMINI_HOME"] = str(gemini_configured)
    picked_home = root / "home-picked"
    picked_workdir = root / "work-picked"
    for path in (picked_home, picked_workdir):
        path.mkdir()
    (picked_home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    configured_env["BATON_HOME"] = str(picked_home)
    picked_checks, picked_transcript, picked_frames = run_configured_turn(
        binary,
        configured_env,
        picked_workdir,
        args.width,
        args.height,
        frames_path,
        "gemini-4-neon",
        "gemini-4-neon",
        "xhigh",
    )
    checks.extend((f"picked-family {name}", ok) for name, ok in picked_checks)
    unpicked_home = root / "home-unpicked"
    unpicked_workdir = root / "work-unpicked"
    for path in (unpicked_home, unpicked_workdir):
        path.mkdir()
    (unpicked_home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    configured_env["BATON_HOME"] = str(unpicked_home)
    unpicked_checks, unpicked_transcript, unpicked_frames = run_configured_turn(
        binary,
        configured_env,
        unpicked_workdir,
        args.width,
        args.height,
        frames_path,
        None,
        "gemini-4-neon",
        "xhigh",
    )
    checks.extend((f"configured-model {name}", ok) for name, ok in unpicked_checks)
    gemini_label = root / "gemini-label"
    (gemini_label / "antigravity-cli").mkdir(parents=True)
    (gemini_label / "antigravity-cli" / "settings.json").write_text(
        json.dumps({"model": "Gemini 4 Carbon (High)"}) + "\n"
    )
    label_env = env.copy()
    label_env["GEMINI_HOME"] = str(gemini_label)
    label_picked_home = root / "home-label-picked"
    label_picked_workdir = root / "work-label-picked"
    for path in (label_picked_home, label_picked_workdir):
        path.mkdir()
    (label_picked_home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    label_env["BATON_HOME"] = str(label_picked_home)
    label_picked_checks, label_picked_transcript, label_picked_frames = run_configured_turn(
        binary,
        label_env,
        label_picked_workdir,
        args.width,
        args.height,
        frames_path,
        "gemini-4-carbon",
        "gemini-4-carbon",
        "high",
    )
    checks.extend((f"label-picked-family {name}", ok) for name, ok in label_picked_checks)
    label_unpicked_home = root / "home-label-unpicked"
    label_unpicked_workdir = root / "work-label-unpicked"
    for path in (label_unpicked_home, label_unpicked_workdir):
        path.mkdir()
    (label_unpicked_home / "config.json").write_text(
        json.dumps({"defaultProvider": "antigravity", "defaultMode": "single"}) + "\n"
    )
    label_env["BATON_HOME"] = str(label_unpicked_home)
    label_unpicked_checks, label_unpicked_transcript, label_unpicked_frames = run_configured_turn(
        binary,
        label_env,
        label_unpicked_workdir,
        args.width,
        args.height,
        frames_path,
        None,
        "gemini-4-carbon",
        "high",
    )
    checks.extend((f"label-configured-model {name}", ok) for name, ok in label_unpicked_checks)
    evidence = Path(args.evidence_dir) / f"antigravity-model-level-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
    (evidence / "screen-picked-family.txt").write_text(
        screen_text(picked_transcript, args.width, args.height) + "\n"
    )
    (evidence / "screen-configured-model.txt").write_text(
        screen_text(unpicked_transcript, args.width, args.height) + "\n"
    )
    (evidence / "frames-picked-family.jsonl").write_text(
        "".join(json.dumps(frame) + "\n" for frame in picked_frames)
    )
    (evidence / "frames-configured-model.jsonl").write_text(
        "".join(json.dumps(frame) + "\n" for frame in unpicked_frames)
    )
    (evidence / "screen-label-picked-family.txt").write_text(
        screen_text(label_picked_transcript, args.width, args.height) + "\n"
    )
    (evidence / "screen-label-configured-model.txt").write_text(
        screen_text(label_unpicked_transcript, args.width, args.height) + "\n"
    )
    (evidence / "frames-label-picked-family.jsonl").write_text(
        "".join(json.dumps(frame) + "\n" for frame in label_picked_frames)
    )
    (evidence / "frames-label-configured-model.jsonl").write_text(
        "".join(json.dumps(frame) + "\n" for frame in label_unpicked_frames)
    )
    summary = {
        "passed": all(ok for _, ok in checks),
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
