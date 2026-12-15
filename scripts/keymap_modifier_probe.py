#!/usr/bin/env python3
"""Prove the keymap guide previews the bindings a held modifier reaches.

The terminal reports left control and left alt with the kitty key protocol.
The guide must name the held modifier and mark the matching action rows, then
clear when the modifier is released.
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

CTRL_PRESS = b"\x1b[57442u"
CTRL_RELEASE = b"\x1b[57442;1:3u"
ALT_PRESS = b"\x1b[57443u"
ALT_RELEASE = b"\x1b[57443;1:3u"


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

    def wait_settled(self, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = probe.read_available(self.master)
            if data:
                self.transcript.extend(data)
            settled = self.text()
            if (
                "keymap |" in settled
                and "start a new thread" in settled
                and "tab/enter complete" not in settled
            ):
                return True
            time.sleep(0.005)
        return False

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
    agent = fake_bin / "fake_codex.py"
    agent.write_text(auto.FAKE_CODEX)
    agent.chmod(0o755)
    for name in ("codex", "claude", "cursor-agent", "grok", "opencode", "antigravity"):
        wrapper = fake_bin / name
        wrapper.write_text(
            "#!/bin/sh\n"
            f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
        )
        wrapper.chmod(0o755)
    (repo / "README.md").write_text("keymap modifier probe\n")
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
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-keymap-modifier-"))
    evidence = Path(args.evidence_dir) / f"keymap-modifier-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = spawn(binary, root)
    probe.set_size(master, args.width, args.height)
    driver = Driver(master, args.width, args.height)
    checks: dict[str, bool] = {}
    error = None
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        for character in "/keymap":
            os.write(master, character.encode())
            time.sleep(0.002)
        driver.pump(0.2)
        os.write(master, b"\r")
        if not driver.wait_settled(2.0):
            raise RuntimeError("/keymap did not open the guide")
        os.write(master, CTRL_PRESS)
        if not driver.wait_for("holding ctrl | 7 of 7 action bindings", 2.0):
            raise RuntimeError("a held control did not preview the bindings")
        checks["ctrl preview"] = True
        checks["matching rows"] = "start a new thread | ctrl+n *" in driver.text()
        os.write(master, CTRL_RELEASE)
        deadline = time.time() + 2.0
        while time.time() < deadline and "holding ctrl" in driver.text():
            driver.pump(0.01)
        checks["ctrl release clears"] = "holding ctrl" not in driver.text()
        os.write(master, ALT_PRESS)
        if not driver.wait_for("holding alt | no action bindings use alt", 2.0):
            raise RuntimeError("a held alt did not name the missing bindings")
        checks["alt preview"] = True
        os.write(master, ALT_RELEASE)
        deadline = time.time() + 2.0
        while time.time() < deadline and "holding alt" in driver.text():
            driver.pump(0.01)
        checks["alt release clears"] = "holding alt" not in driver.text()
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
    (Path(args.evidence_dir) / "keymap-modifier-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
