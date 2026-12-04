#!/usr/bin/env python3
"""Prove a repository-owned terminal command needs trust and then runs.

The probe writes a `baton.json` with a terminal command in an isolated project,
opens `/term` in the real TUI, requires the trust prompt, presses `y`, and
requires the command output on screen. It then closes the pane and quits.
"""

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(binary: str, evidence: Path, timeout: float) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-project-term-home-"))
    project = Path(tempfile.mkdtemp(prefix="baton-project-term-"))
    (project / "baton.json").write_text(
        json.dumps(
            {
                "terminal": {
                    "shell": "/bin/sh",
                    "args": ["-c", "printf 'PROJECT_TERM_OK\\n'; sleep 2"],
                    "cwd": ".",
                    "env": {"PROJECT_TERM_PROBE": "1"},
                }
            }
        )
        + "\n"
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(binary, [binary], env)
    transcript = bytearray()
    try:
        probe.set_size(master, 120, 34)
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 3.0, transcript)
        os.write(master, b"/term\r")
        if not probe.wait_for(master, "trust project terminal", timeout, transcript):
            raise RuntimeError("the project terminal trust prompt did not open")
        probe.pump(master, 0.3, transcript)
        screen = probe.Screen(120, 34)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        text = "\n".join(screen.lines())
        for value in ["$ /bin/sh -c", "PROJECT_TERM_PROBE = [set]", "y or enter trust and open"]:
            if value not in text:
                raise RuntimeError(f"trust prompt missing: {value}")
        (evidence / "trust-screen.txt").write_text(text + "\n")
        os.write(master, b"y")
        if not probe.wait_for(master, "PROJECT_TERM_OK", timeout, transcript):
            raise RuntimeError("the trusted project terminal did not print its output")
        probe.pump(master, 0.5, transcript)
        screen = probe.Screen(120, 34)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        final = "\n".join(screen.lines())
        (evidence / "terminal-screen.txt").write_text(final + "\n")
        os.write(master, b"\x07")
        probe.pump(master, 0.5, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None
        return {
            "exit_code": exit_code,
            "project_terminal_output": "PROJECT_TERM_OK" in final,
            "passed": exit_code == 0 and "PROJECT_TERM_OK" in final,
        }
    finally:
        try:
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            screen = probe.Screen(120, 34)
            screen.feed(bytes(transcript).decode("utf-8", "replace"))
            (evidence / "failure-screen.txt").write_text(
                "\n".join(screen.lines()) + "\n"
            )
        except Exception:  # noqa: BLE001 - keep cleanup running
            pass
        if pid is not None:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except OSError:
                pass
        try:
            os.close(master)
        except OSError:
            pass
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(project, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"project-terminal-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, evidence, args.timeout)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
