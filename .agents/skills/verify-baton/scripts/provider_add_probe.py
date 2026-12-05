#!/usr/bin/env python3
"""Prove the /switch add form creates a configured ACP agent and runs it."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

spec = importlib.util.spec_from_file_location("agent_probe", HERE / "tui_agent_provider_probe.py")
agent_probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(agent_probe)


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


def type_text(master, text, transcript):
    for character in text:
        os.write(master, character.encode())
        pump(master, 0.03, transcript)


def launch(binary: Path, home: Path, work: Path, width: int, height: int, timeout: float):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, width, height)
    transcript = bytearray()
    if not wait_for(master, "Ask anything", timeout, transcript, width, height):
        raise RuntimeError("TUI never became ready")
    pump(master, 2.0, transcript)
    return pid, master, transcript


def stop(master, pid, transcript):
    os.write(master, b"/quit\r")
    pump(master, 0.5, transcript)
    return reap(pid, 10)


def run(binary: Path, evidence: Path, timeout: float, width: int, height: int) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-provider-add-"))
    home = root / "home"
    home.mkdir()
    work = root / "work"
    work.mkdir()
    agent = root / "fake_agent.py"
    agent.write_text(agent_probe.FAKE_AGENT)
    agent.chmod(0o755)
    checks: dict[str, bool] = {}
    first_pid = None
    first_master = None
    second_pid = None
    second_master = None
    first_transcript = bytearray()
    second_transcript = bytearray()
    first_exit = None
    second_exit = None
    try:
        first_pid, first_master, first_transcript = launch(
            binary, home, work, width, height, timeout
        )
        os.write(first_master, b"/switch\r")
        checks["switch picker"] = wait_for(
            first_master, "switch harness | a add", timeout, first_transcript, width, height
        )
        os.write(first_master, b"a")
        checks["add form"] = wait_for(
            first_master,
            "add a configured agent | step 1/4",
            timeout,
            first_transcript,
            width,
            height,
        )
        type_text(first_master, "my-agent", first_transcript)
        os.write(first_master, b"\r")
        checks["name step"] = wait_for(
            first_master,
            "add a configured agent | step 2/4",
            timeout,
            first_transcript,
            width,
            height,
        )
        type_text(first_master, str(agent), first_transcript)
        os.write(first_master, b"\r")
        checks["command step"] = wait_for(
            first_master,
            "add a configured agent | step 3/4",
            timeout,
            first_transcript,
            width,
            height,
        )
        os.write(first_master, b"\r")
        checks["args step"] = wait_for(
            first_master,
            "add a configured agent | step 4/4",
            timeout,
            first_transcript,
            width,
            height,
        )
        type_text(first_master, "fake-1", first_transcript)
        os.write(first_master, b"\r")
        checks["restart notice"] = wait_for(
            first_master,
            "restart Baton to load it",
            timeout,
            first_transcript,
            width,
            height,
        )
        (evidence / "first-screen.txt").write_text(
            screen_text(first_transcript, width, height) + "\n"
        )
        (evidence / "first-transcript.raw").write_bytes(bytes(first_transcript))
        config = json.loads((home / "config.json").read_text())
        entry = config.get("agents", {}).get("my-agent", {})
        config_ok = (
            entry.get("command") == str(agent)
            and entry.get("args") == ["--acp"]
            and entry.get("model") == "fake-1"
        )
        first_exit = stop(first_master, first_pid, first_transcript)
        first_pid = None
        first_master = None

        second_pid, second_master, second_transcript = launch(
            binary, home, work, width, height, timeout
        )
        os.write(second_master, b"/switch my-agent\r")
        checks["switched after restart"] = wait_for(
            second_master,
            "switched to agent my-agent",
            timeout,
            second_transcript,
            width,
            height,
        )
        type_text(second_master, "hello", second_transcript)
        os.write(second_master, b"\r")
        checks["agent reply"] = wait_for(
            second_master, "ZQ7", timeout, second_transcript, width, height
        )
        pump(second_master, 0.5, second_transcript)
        final = screen_text(second_transcript, width, height)
        (evidence / "screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(second_transcript))
        second_exit = stop(second_master, second_pid, second_transcript)
        second_pid = None
        second_master = None
        result = {
            "binary": str(binary),
            "checks": checks,
            "config": entry,
            "config_ok": config_ok,
            "first_exit": first_exit,
            "second_exit": second_exit,
            "final_has_agent_header": "my-agent" in final,
            "final_has_reply": "ZQ7" in final,
        }
        result["passed"] = (
            all(checks.values())
            and config_ok
            and first_exit == 0
            and second_exit == 0
            and result["final_has_agent_header"]
            and result["final_has_reply"]
        )
        if not result["passed"]:
            result["screen"] = final
        return result
    finally:
        for pid, master in ((first_pid, first_master), (second_pid, second_master)):
            if pid is not None:
                try:
                    os.kill(pid, 15)
                except OSError:
                    pass
                try:
                    os.waitpid(pid, 0)
                except OSError:
                    pass
            if master is not None:
                try:
                    os.close(master)
                except OSError:
                    pass
        shutil.rmtree(root, ignore_errors=True)

def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir) / f"provider-add-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, evidence, args.timeout, args.width, args.height)
    except Exception as error:  # noqa: BLE001
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
