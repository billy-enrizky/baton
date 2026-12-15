#!/usr/bin/env python3
"""Prove a side chat does not inherit Codex persistent effort."""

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
    root = Path(tempfile.mkdtemp(prefix="baton-side-chat-effort-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    codex_home = root / "codex"
    for path in (home, workdir, bin_dir, codex_home):
        path.mkdir()
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("side chat effort probe\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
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

    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for_screen("Ask anything", args.timeout)
        os.write(master, b"/effort persistent\r")
        checks["source effort set"] = wait_for_screen("effort persistent", args.timeout)
        os.write(master, b"/btw hi\r")
        checks["side chat cleared"] = wait_for_screen(
            "persistent effort cleared for the side chat", args.timeout
        )
        checks["side chat header clean"] = "effort persistent" not in screen_text()
        os.write(master, b"\t")
        checks["source keeps effort"] = wait_for_screen("effort persistent", args.timeout)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / (
        f"side-chat-effort-{args.label}-{int(time.time())}-{os.getpid()}"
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
