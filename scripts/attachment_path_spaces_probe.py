#!/usr/bin/env python3
"""Prove image, file, and preview commands accept paths with spaces.

A quoted image path, a bare file path with spaces, and a quoted preview path
must all reach their handler in the real TUI instead of the usage line.
"""

from __future__ import annotations

import codecs
import importlib.util
import json
import os
import pty
import shlex
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SKILL = HERE.parent / ".agents" / "skills" / "verify-baton" / "scripts"
spec = importlib.util.spec_from_file_location("tui_probe", SKILL / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)
delegate = importlib.util.spec_from_file_location(
    "auto_delegate_probe", SKILL / "auto_delegate_probe.py"
)
auto = importlib.util.module_from_spec(delegate)
delegate.loader.exec_module(auto)


class Driver:
    def __init__(self, master, width: int, height: int) -> None:
        self.master = master
        self.screen = probe.Screen(width, height)
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.offset = 0
        self.transcript = bytearray()

    def pump(self, seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = probe.read_available(self.master)
            if data:
                self.transcript.extend(data)
            self._feed()
            time.sleep(0.005)

    def _feed(self) -> None:
        if self.offset >= len(self.transcript):
            return
        self.screen.feed(
            self.decoder.decode(bytes(self.transcript[self.offset :]), final=False)
        )
        self.offset = len(self.transcript)

    def text(self) -> str:
        self._feed()
        return "\n".join(self.screen.lines())

    def wait_for(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = probe.read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle in self.text():
                return True
            time.sleep(0.005)
        return False

    def type_line(self, text: str) -> None:
        for character in text:
            os.write(self.master, character.encode())
            time.sleep(0.002)
        os.write(self.master, b"\r")

    def close(self, pid: int) -> None:
        try:
            os.write(self.master, b"\x03")
            time.sleep(0.2)
            os.write(self.master, b"\x03")
            time.sleep(0.3)
        except OSError:
            pass
        try:
            probe.reap(pid, 5)
        except (OSError, ChildProcessError):
            pass
        try:
            os.close(self.master)
        except OSError:
            pass


def spawn(binary: Path, root: Path):
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    for directory in (home, repo, fake_bin):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    agent = fake_bin / "fake_codex.py"
    agent.write_text(auto.FAKE_CODEX)
    agent.chmod(0o755)
    wrapper = fake_bin / "codex"
    wrapper.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    wrapper.chmod(0o755)
    (repo / "screen shot.png").write_bytes(b"png")
    (repo / "notes with spaces.txt").write_text("one\ntwo\nthree\n")
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], os.environ)
    return pid, master


def main() -> int:
    parser = importlib.import_module("argparse").ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=110)
    parser.add_argument("--height", type=int, default=32)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-attachment-spaces-"))
    evidence = Path(args.evidence_dir) / f"attachment-spaces-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = spawn(binary, root)
    probe.set_size(master, args.width, args.height)
    driver = Driver(master, args.width, args.height)
    checks: dict[str, bool] = {}
    error = None
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        driver.type_line('/image "screen shot.png"')
        if not driver.wait_for("image attached:", 2.0):
            raise RuntimeError("a quoted image path did not stage")
        checks["quoted image"] = "shot.png" in driver.text()
        driver.type_line("/image clear")
        driver.pump(0.2)
        driver.type_line("/file notes with spaces.txt")
        if not driver.wait_for("file attached:", 2.0):
            raise RuntimeError("a bare file path with spaces did not stage")
        checks["spaced file"] = True
        driver.type_line("/file clear")
        driver.pump(0.2)
        driver.type_line('/preview "notes with spaces.txt"')
        if not driver.wait_for("notes with spaces.txt", 2.0):
            raise RuntimeError("a quoted preview path did not open")
        checks["quoted preview"] = True
        checks["preview header"] = "o editor" in driver.text()
        passed = all(checks.values())
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        passed = False
    finally:
        (evidence / "screen.txt").write_text(driver.text() + "\n")
        driver.close(pid)
    summary = {
        "binary": probe.binary_identity(binary),
        "checks": checks,
        "error": error,
        "passed": passed,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "attachment-spaces-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
