#!/usr/bin/env python3
"""Prove an ACP harness receives a staged image as a base64 content block."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FAKE_AGENT = r'''#!/usr/bin/env python3
import json, os, sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

session_id = "fake-session"
capture = os.environ.get("BATON_PROBE_CAPTURE")
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except Exception:
        continue
    method = frame.get("method")
    message_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": message_id, "result": {}})
    elif method == "session/prompt":
        if capture:
            with open(capture, "w") as handle:
                json.dump(frame.get("params", {}), handle)
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "IMAGE_OK"}},
        }})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "state_update", "state": "idle",
                       "stopReason": "end_turn"},
        }})
        send({"jsonrpc": "2.0", "id": message_id, "result": {"stopReason": "end_turn"}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def type_keys(master, keys, transcript):
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.01, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-acp-image-"))
    home = root / "home"
    workdir = root / "project"
    home.mkdir()
    workdir.mkdir()
    agent = root / "fake_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    capture = root / "prompt.json"
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "fake": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "env": {"BATON_PROBE_CAPTURE": str(capture)},
                        "model": "fake-model",
                    }
                }
            }
        )
    )
    (workdir / "shot.png").write_bytes(b"png")

    evidence = Path(args.evidence_dir) / f"acp-image-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "fake"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    prompt = {}
    try:
        assert wait_for(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/image shot.png", transcript)
        os.write(master, b"\r")
        checks.append(("image staged", wait_for(master, "image attached", args.timeout, transcript, args.width, args.height)))
        type_keys(master, "look at this", transcript)
        os.write(master, b"\r")
        checks.append(("turn replied", wait_for(master, "IMAGE_OK", args.timeout, transcript, args.width, args.height)))
        deadline = time.time() + 5
        while time.time() < deadline and not capture.is_file():
            pump(master, 0.1, transcript)
        if capture.is_file():
            prompt = json.loads(capture.read_text())
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    blocks = prompt.get("prompt", []) if isinstance(prompt.get("prompt"), list) else []
    text_blocks = [block for block in blocks if block.get("type") == "text"]
    image_blocks = [block for block in blocks if block.get("type") == "image"]
    checks.append(("prompt captured", bool(blocks)))
    checks.append(("text block kept", any(block.get("text") == "look at this" for block in text_blocks)))
    checks.append(("one image block", len(image_blocks) == 1))
    checks.append(("png media type", image_blocks and image_blocks[0].get("mimeType") == "image/png"))
    checks.append(("base64 payload exact", image_blocks and image_blocks[0].get("data") == "cG5n"))
    checks.append(("marker stripped", all("[image: " not in json.dumps(block) for block in blocks)))

    (evidence / "prompt.json").write_text(json.dumps(prompt, indent=2))
    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "acp-image-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
