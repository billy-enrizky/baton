#!/usr/bin/env python3
"""Prove the view-transition guard handles release-aware and press-only keys.

A release-aware terminal sends a release event after the Enter that opened a
picker. That release must end the transition guard so the next Enter acts
immediately. A press-only terminal sends no release, so a second Enter inside
the window must stay blocked and the notice must explain how to recover.
"""

from __future__ import annotations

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

ENTER_PRESS = b"\x1b[13u"
ENTER_RELEASE = b"\x1b[13;1:3u"
ENTER_REPEAT = b"\x1b[13;1:2u"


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
    (repo / "README.md").write_text("guard release probe\n")
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], os.environ)
    return pid, master


class Driver:
    def __init__(self, master, width: int, height: int) -> None:
        self.master = master
        self.width = width
        self.height = height
        self.screen = probe.Screen(width, height)
        self.decoder = None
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
        if self.decoder is None:
            import codecs

            self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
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

    def wait_settled_picker(self, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = probe.read_available(self.master)
            if data:
                self.transcript.extend(data)
            settled = self.text()
            if all(
                label in settled
                for label in (
                    "claude",
                    "codex",
                    "cursor",
                    "grok",
                    "opencode",
                    "antigravity",
                )
            ) and "tab/enter complete" not in settled:
                return True
            time.sleep(0.005)
        return False

    def type_text(self, text: str) -> None:
        for character in text:
            os.write(self.master, character.encode())
            time.sleep(0.002)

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


def run_release_path(binary: Path, root: Path, width: int, height: int) -> dict:
    pid, master = spawn(binary, root / "release")
    probe.set_size(master, width, height)
    driver = Driver(master, width, height)
    result: dict[str, object] = {}
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        driver.type_text("/model")
        driver.pump(0.2)
        started = time.time()
        os.write(master, ENTER_PRESS)
        if not driver.wait_for("Model: choose a harness", 2.0):
            raise RuntimeError("the press did not open the harness picker")
        if not driver.wait_settled_picker(2.0):
            raise RuntimeError("the harness picker did not settle")
        os.write(master, ENTER_RELEASE)
        driver.pump(0.02)
        os.write(master, ENTER_PRESS)
        if not driver.wait_for("claude models |", 1.0):
            raise RuntimeError("the release did not end the transition guard")
        result["release_ms"] = int((time.time() - started) * 1000)
        result["release_guard_notice"] = "ignored while the view changes" in driver.text()
    finally:
        driver.close(pid)
    return result


def run_press_only_path(binary: Path, root: Path, width: int, height: int) -> dict:
    pid, master = spawn(binary, root / "press")
    probe.set_size(master, width, height)
    driver = Driver(master, width, height)
    result: dict[str, object] = {}
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        driver.type_text("/model")
        driver.pump(0.2)
        os.write(master, b"\r")
        if not driver.wait_for("Model: choose a harness", 2.0):
            raise RuntimeError("the press did not open the harness picker")
        os.write(master, b"\r")
        driver.pump(0.3)
        result["held_enter_blocked"] = "ignored while the view changes" in driver.text()
        result["picker_still_open"] = "Model: choose a harness" in driver.text()
        if not result["held_enter_blocked"] or not result["picker_still_open"]:
            raise RuntimeError("a press-only held Enter confirmed the picker")
        # A navigation key ends the guard, and the next Enter opens the list.
        os.write(master, b"\x1b[B")
        driver.pump(0.1)
        os.write(master, b"\x1b[A")
        driver.pump(0.1)
        os.write(master, b"\r")
        if not driver.wait_for("claude models |", 2.0):
            raise RuntimeError("the guard did not clear after a navigation key")
        result["recovered"] = True
    finally:
        driver.close(pid)
    return result


def run_repeat_guard(binary: Path, root: Path, width: int, height: int) -> dict:
    pid, master = spawn(binary, root / "repeat")
    probe.set_size(master, width, height)
    driver = Driver(master, width, height)
    result: dict[str, object] = {}
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        driver.type_text("/model")
        driver.pump(0.2)
        os.write(master, ENTER_PRESS)
        if not driver.wait_for("Model: choose a harness", 2.0):
            raise RuntimeError("the press did not open the harness picker")
        if not driver.wait_settled_picker(2.0):
            raise RuntimeError("the harness picker did not settle")
        os.write(master, ENTER_REPEAT)
        driver.pump(0.3)
        settled = driver.text()
        result["repeat_notice"] = "ignored while the view changes" in settled
        result["picker_still_open"] = "Model: choose a harness" in settled
        result["repeat_blocked"] = (
            result["picker_still_open"] and "claude models |" not in settled
        )
        if not result["repeat_blocked"]:
            result["screen"] = settled[-1800:]
    finally:
        driver.close(pid)
    return result


def run_repeat_text(binary: Path, root: Path, width: int, height: int) -> dict:
    pid, master = spawn(binary, root / "text")
    probe.set_size(master, width, height)
    driver = Driver(master, width, height)
    result: dict[str, object] = {}
    try:
        if not driver.wait_for("Ask anything", 20.0):
            raise RuntimeError("the TUI did not show the composer")
        os.write(master, b"\x1b[122;1:2u")
        driver.pump(0.05)
        os.write(master, b"\x1b[122;1:2u")
        driver.pump(0.05)
        os.write(master, b"\x1b[113u")
        driver.pump(0.2)
        result["repeat_text"] = "zzq" in driver.text()
        if not result["repeat_text"]:
            result["screen"] = driver.text()[-1200:]
    finally:
        driver.close(pid)
    return result


def main() -> int:
    parser = importlib.import_module("argparse").ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-guard-release-"))
    evidence = Path(args.evidence_dir) / f"guard-release-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary: dict[str, object] = {"binary": probe.binary_identity(binary)}
    passed = False
    try:
        summary["release"] = run_release_path(binary, root, args.width, args.height)
        summary["press_only"] = run_press_only_path(binary, root, args.width, args.height)
        summary["repeat"] = run_repeat_guard(binary, root, args.width, args.height)
        summary["repeat_text"] = run_repeat_text(binary, root, args.width, args.height)
        passed = (
            not summary["release"]["release_guard_notice"]
            and summary["press_only"]["held_enter_blocked"]
            and summary["press_only"]["picker_still_open"]
            and summary["press_only"]["recovered"]
            and summary["repeat"]["repeat_blocked"]
            and summary["repeat"]["picker_still_open"]
            and summary["repeat"]["repeat_notice"]
            and summary["repeat_text"]["repeat_text"]
        )
    except Exception as error:  # noqa: BLE001
        summary["error"] = str(error)
    summary["passed"] = passed
    summary["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "guard-release-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
