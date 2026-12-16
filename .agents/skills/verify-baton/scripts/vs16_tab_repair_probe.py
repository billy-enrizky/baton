#!/usr/bin/env python3
"""Prove a VS16 tab title changes style through a full repaint in the real TUI."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

TITLE = "☕️☁️ Task"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-vs16-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence = Path(args.evidence_dir) / f"vs16-tab-repair-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)

    transcript = bytearray()
    checks: dict[str, bool] = {}
    error = None
    try:
        probe.set_size(master, 100, 30)
        if not probe.wait_for(master, "Ask anything", args.timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 0.6, transcript)

        os.write(master, f"/rename {TITLE}\r".encode())
        probe.pump(master, 0.6, transcript)
        renamed = bytes(transcript).decode("utf-8", "replace")
        title_seen = all(part in renamed for part in ("☕️", "☁️", "Task", "renamed to"))

        os.write(master, b"/new\r")
        if not probe.wait_for(master, "2:New thread", args.timeout, transcript):
            raise RuntimeError("the second tab never became ready")
        probe.pump(master, 0.6, transcript)

        marker = len(transcript)
        os.write(master, b"\t")
        probe.pump(master, 0.8, transcript)
        fresh = bytes(transcript[marker:])
        clear_seen = b"\x1b[2J" in fresh or b"\x1b[3J" in fresh
        switched = fresh.decode("utf-8", "replace")
        title_again = all(part in switched for part in ("☕️", "☁️", "Task"))
        checks["emoji title reached the tab strip"] = title_seen
        checks["tab style change cleared the viewport"] = clear_seen
        checks["the VS16 title was painted again after the switch"] = title_again
    except Exception as failure:
        error = str(failure)
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.3)
        except OSError:
            pass
        try:
            probe.reap(pid, 3)
        except Exception:
            try:
                os.kill(pid, 9)
            except OSError:
                pass
        (evidence / "transcript.bin").write_bytes(bytes(transcript))
        summary = {
            "probe": "vs16-tab-repair",
            "passed": all(checks.values()) and error is None,
            "checks": checks,
            "error": error,
            "binary": probe.binary_identity(binary),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))

    return 0 if all(checks.values()) and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
