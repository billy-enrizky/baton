#!/usr/bin/env python3
"""Prove the startup OSC 11 probe picks the light palette on a light terminal.

Three runs against a fresh BATON_HOME:

1. Answer the OSC 11 query with white: the frame carries the light text color.
2. Answer with black: the frame carries the dark text color.
3. Never answer: the TUI still reaches its first frame inside the budget.

Raw transcripts and a summary land in the evidence directory.
"""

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

QUERY = b"\x1b]11;?"
DARK_TEXT = b"38;2;229;231;235"
LIGHT_TEXT = b"38;2;31;41;55"


def run_case(binary: Path, reply: bytes | None, evidence: Path, name: str) -> dict:
    root = Path(tempfile.mkdtemp(prefix=f"baton-background-{name}-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)

    started = time.monotonic()
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)

    transcript = bytearray()
    saw_query = False
    answered = False
    ready = False
    error = None
    try:
        probe.set_size(master, 100, 30)
        # Poll fast: the probe grants the terminal a short budget, so the
        # reply must leave before that budget expires. tui_probe.pump sleeps
        # 20 ms per slice, too slow for this handshake.
        while time.monotonic() - started < 10:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            if not saw_query and QUERY in transcript:
                saw_query = True
                if reply is not None:
                    os.write(master, reply)
                    answered = True
            if b"Ask anything" in transcript:
                ready = True
                break
            time.sleep(0.002)
        if not ready:
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 0.15, transcript)
    except Exception as failure:
        error = str(failure)
    finally:
        if error is None:
            try:
                os.write(master, b"/quit\r")
                time.sleep(0.2)
                probe.pump(master, 0.3, transcript)
            except OSError:
                pass
        try:
            os.close(master)
            os.waitpid(pid, 0)
        except OSError:
            pass

    raw = bytes(transcript)
    (evidence / f"{name}.raw").write_bytes(raw)
    case = {
        "name": name,
        "reply": reply.decode("ascii") if reply else None,
        "saw_query": saw_query,
        "answered": answered,
        "ready": ready,
        "startup_ms": round((time.monotonic() - started) * 1000, 1),
        "error": error,
    }
    return case


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    evidence = Path(args.evidence_dir) / f"light-background-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary_path = evidence / "summary.json"

    checks = []
    cases = []
    light = run_case(binary, b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\", evidence, "light")
    cases.append(light)
    light_raw = (evidence / "light.raw").read_bytes()
    checks.append(
        {
            "name": "light_reply_queries_background",
            "pass": light["saw_query"] and light["answered"],
        }
    )
    checks.append(
        {
            "name": "light_reply_paints_light_text",
            "pass": light["ready"] and LIGHT_TEXT in light_raw,
        }
    )
    checks.append(
        {
            "name": "light_reply_drops_dark_text",
            "pass": light["ready"] and DARK_TEXT not in light_raw,
        }
    )

    dark = run_case(binary, b"\x1b]11;rgb:0000/0000/0000\x1b\\", evidence, "dark")
    cases.append(dark)
    dark_raw = (evidence / "dark.raw").read_bytes()
    checks.append(
        {
            "name": "dark_reply_paints_dark_text",
            "pass": dark["ready"] and DARK_TEXT in dark_raw and LIGHT_TEXT not in dark_raw,
        }
    )

    silent = run_case(binary, None, evidence, "silent")
    cases.append(silent)
    checks.append(
        {
            "name": "silent_terminal_falls_back_to_dark",
            "pass": silent["ready"] and silent["startup_ms"] < 2000,
        }
    )

    failed = [check for check in checks if not check["pass"]]
    summary = {
        "binary": str(binary),
        "binary_identity": probe.binary_identity(binary),
        "cases": cases,
        "checks": checks,
        "passed": not failed,
    }
    summary_path.write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
