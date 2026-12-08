#!/usr/bin/env python3
"""Prove /image sends Claude a base64 image block in the current thread."""

from __future__ import annotations

import argparse
import base64
import json
import os
import pty
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

IMAGE_BYTES = b"\x89PNG\r\n\x1a\n"
FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_IMAGE_LOG")

for line in sys.stdin:
    try:
        message = json.loads(line)
    except json.JSONDecodeError:
        continue
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(message) + "\n")
    print(json.dumps({
        "type": "stream_event",
        "session_id": "claude-image",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "IMAGE_OK"},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "IMAGE_OK",
        "session_id": "claude-image",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-claude-image-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    for path in (home, workdir, bin_dir, claude_home):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    image = workdir / "shot.png"
    image.write_bytes(IMAGE_BYTES)
    (workdir / "README.md").write_text("claude image attachment probe\n")
    log = root / "user-message.jsonl"

    evidence = Path(args.evidence_dir) / f"claude-image-attachment-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_home)
        env["BATON_IMAGE_LOG"] = str(log)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()

    def screen_text() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if needle in screen_text():
                return True
        return False

    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen("Ask anything", args.timeout), "composer"
        for character in "/image":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("image picker visible", wait_for_screen("images | enter attach", args.timeout)))
        os.write(master, b"\r")
        checks.append(("image staged", wait_for_screen("image attached", args.timeout)))
        for character in "describe this":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("turn completed", wait_for_screen("IMAGE_OK", args.timeout)))
        time.sleep(0.5)
        pump(master, 0.2, transcript)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    user_message = {}
    if log.exists():
        for line in log.read_text().splitlines():
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            if message.get("type") == "user":
                user_message = message
    content = user_message.get("message", {}).get("content", [])
    if not isinstance(content, list):
        content = []
    text_blocks = [block for block in content if block.get("type") == "text"]
    image_blocks = [block for block in content if block.get("type") == "image"]
    expected = base64.b64encode(IMAGE_BYTES).decode("ascii")
    checks.append(("text input present", any(block.get("text") == "describe this" for block in text_blocks)))
    checks.append(("marker stripped", all("[image:" not in block.get("text", "") for block in text_blocks)))
    checks.append(("one image block", len(image_blocks) == 1))
    checks.append(("base64 source", image_blocks[0].get("source", {}).get("type") == "base64" if image_blocks else False))
    checks.append(("png media type", image_blocks[0].get("source", {}).get("media_type") == "image/png" if image_blocks else False))
    checks.append(("image payload exact", image_blocks[0].get("source", {}).get("data") == expected if image_blocks else False))
    rendered = screen_text()
    checks.append(("compact attachment row", "image: shot.png" in rendered))
    checks.append(("raw marker hidden", "[image:" not in rendered))
    (evidence / "screen.txt").write_text(rendered)
    (evidence / "user-message.jsonl").write_text(log.read_text() if log.exists() else "")
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    latest = Path(args.evidence_dir) / "claude-image-attachment-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
