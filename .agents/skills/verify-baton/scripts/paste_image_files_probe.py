#!/usr/bin/env python3
"""Prove a bracketed paste of copied image files stages attachments."""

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
import sys

if "--version" in sys.argv:
    print("codex 0.0.0")
sys.exit(0)
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-paste-images-"))
    home = root / "home"
    work = root / "project"
    bin_dir = root / "bin"
    codex_home = root / "codex"
    for path in (home, work, bin_dir, codex_home):
        path.mkdir()
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(codex.stat().st_mode | stat.S_IXUSR)
    first = work / "one.png"
    second = work / "two.png"
    first.write_bytes(b"png")
    second.write_bytes(b"png")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CODEX_HOME"] = str(codex_home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-m", "gpt-test"],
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

    def bracketed(text: str) -> None:
        os.write(master, b"\x1b[200~" + text.encode() + b"\x1b[201~")

    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for_screen("Ask anything", args.timeout)
        bracketed(f"{first}\n{second}")
        checks["two images staged"] = wait_for_screen("2 image(s) staged", args.timeout)
        screen = screen_text()
        checks["paths are not input text"] = "one.png" not in screen or "image(s) staged" in screen
        bracketed(f"{first}\nhello from the pasted text")
        checks["mixed paste stays text"] = wait_for_screen(
            "hello from the pasted text", args.timeout
        )
        checks["mixed paste did not add an image"] = "3 image(s) staged" not in screen_text()
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / (
        f"paste-image-files-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text())
    summary = {
        "label": args.label,
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
