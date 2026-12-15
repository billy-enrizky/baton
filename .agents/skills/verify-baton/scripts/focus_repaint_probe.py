#!/usr/bin/env python3
"""Prove a focus gain clears terminal corruption and repaints the TUI."""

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
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-focus-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence_dir = Path(args.evidence_dir)
    evidence = evidence_dir / f"focus-repaint-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)

    transcript = bytearray()
    corrupted = False
    clear_seen = False
    frame_restored = False
    error = None
    try:
        probe.set_size(master, 100, 30)
        if not probe.wait_for(master, "Ask anything", 15, transcript):
            raise RuntimeError("TUI never became ready")
        screen = probe.Screen(100, 30)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        screen.feed("\x1b[1;1HXXXXXXXX")
        corrupted = "XXXXXXXX" in "\n".join(screen.lines())
        marker = len(transcript)
        os.write(master, b"\x1b[I")
        probe.pump(master, 0.3, transcript)
        if b"\x1b[6n" in transcript[marker:]:
            # Terminal::clear reads the cursor position before clearing.
            os.write(master, b"\x1b[1;1R")
        probe.pump(master, 1.0, transcript)
        fresh = bytes(transcript[marker:]).decode("utf-8", "replace")
        clear_seen = "\x1b[2J" in fresh or "\x1b[3J" in fresh
        screen.feed(fresh)
        text = "\n".join(screen.lines())
        frame_restored = "Ask anything" in text and "XXXXXXXX" not in text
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
        try:
            os.close(master)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)

    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    passed = error is None and corrupted and clear_seen and frame_restored
    summary = {
        "passed": passed,
        "corrupted_screen": corrupted,
        "clear_seen": clear_seen,
        "frame_restored": frame_restored,
        "error": error,
        "binary": probe.binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
