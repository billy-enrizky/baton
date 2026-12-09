#!/usr/bin/env python3
"""Prove /image stages a local image and Codex receives a localImage item."""

from __future__ import annotations

import argparse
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

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_IMAGE_LOG")


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")


native_id = "image-native"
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
        record(frame)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "image-turn", "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": "image-turn",
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "image-message", "text": "IMAGE_OK", "phase": "final_answer"}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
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
    root = Path(tempfile.mkdtemp(prefix="baton-image-attachment-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    codex_home = root / "codex"
    for path in (home, workdir, bin_dir, codex_home):
        path.mkdir()
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    image = workdir / "shot.png"
    image.write_bytes(
        bytes.fromhex(
            "89504e470d0a1a0a0000000d49484452000000080000000808020000004b6d29dc"
            "0000001749444154789c63f8cf0004ff3149eca2ffa152834e0700e9303fc"
            "1cfce2aab0000000049454e44ae426082"
        )
    )
    (workdir / "README.md").write_text("image attachment probe\n")
    log = root / "turn-start.jsonl"

    evidence = Path(args.evidence_dir) / f"image-attachment-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CODEX_HOME"] = str(codex_home)
        env["BATON_IMAGE_LOG"] = str(log)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-m", "test/model"],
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
        checks.append(
            (
                "image picker visible",
                wait_for_screen("images | enter attach", args.timeout),
            )
        )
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

    params = {}
    if log.exists():
        for line in log.read_text().splitlines():
            try:
                frame = json.loads(line)
            except json.JSONDecodeError:
                continue
            if frame.get("method") == "turn/start":
                params = frame.get("params", {})
    items = params.get("input", []) if isinstance(params, dict) else []
    text_items = [item for item in items if item.get("type") == "text"]
    image_items = [item for item in items if item.get("type") == "localImage"]
    checks.append(("text input present", any(item.get("text") == "describe this" for item in text_items)))
    checks.append(("local image present", any(str(item.get("path", "")).endswith("shot.png") for item in image_items)))
    checks.append(("marker stripped", all("[image:" not in item.get("text", "") for item in text_items)))
    checks.append(("one image item", len(image_items) == 1))
    rendered = screen_text()
    checks.append(("compact attachment row", "image: shot.png" in rendered))
    checks.append(
        (
            "inline image preview",
            any(character in rendered for character in "▀░▒▓█"),
        )
    )
    checks.append(("raw marker hidden", "[image:" not in rendered))
    (evidence / "screen.txt").write_text(rendered)
    (evidence / "turn-start.jsonl").write_text(log.read_text() if log.exists() else "")
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    latest = Path(args.evidence_dir) / "image-attachment-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
