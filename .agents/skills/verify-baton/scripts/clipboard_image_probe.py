#!/usr/bin/env python3
"""Prove a clipboard image stages through Ctrl+V and /image paste in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
    "0000000d49444154789c6360000002000100e221bc330000000049454e44ae426082"
)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "PASTE_OK",
        "session_id": "clipboard-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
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


def set_clipboard_image(path: Path) -> bool:
    script = f'set the clipboard to (read (POSIX file "{path}") as «class PNGf»)'
    result = subprocess.run(["osascript", "-e", script], capture_output=True, text=True)
    return result.returncode == 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-clipboard-image-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_dir = root / "claude"
    for path in (home, workdir, bin_dir, claude_dir):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    image = workdir / "shot.png"
    image.write_bytes(PNG)
    saved_clipboard = subprocess.run(["pbpaste"], capture_output=True).stdout

    evidence = Path(args.evidence_dir) / f"clipboard-image-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    checks.append(("clipboard seeded", set_clipboard_image(image)))

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_dir)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        os.write(master, b"\x16")
        checks.append(
            (
                "ctrl+v stages the clipboard image",
                wait_for_screen(master, "image pasted", args.timeout, transcript, args.width, args.height),
            )
        )
        for character in "describe this":
            os.write(master, character.encode())
            pump(master, 0.02, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "turn completes",
                wait_for_screen(master, "PASTE_OK", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.4, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(rendered + "\n")
        checks.append(("attachment row", "image: clipboard-" in rendered))

        os.write(master, b"/image clear\r")
        pump(master, 0.3, transcript)
        os.write(master, b"/image paste\r")
        checks.append(
            (
                "/image paste stages the clipboard image",
                wait_for_screen(master, "image pasted", args.timeout, transcript, args.width, args.height),
            )
        )
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        subprocess.run(["pbcopy"], input=saved_clipboard)

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    (Path(args.evidence_dir) / "clipboard-image-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
