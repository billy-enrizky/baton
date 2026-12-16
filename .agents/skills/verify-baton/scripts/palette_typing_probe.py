#!/usr/bin/env python3
"""Measure key-to-echo latency in the dark and light palettes.

The terminal answers OSC 11 white for the light run and black for the dark
run. Each sample writes one character and times the next output frame that
carries it. The budget is a generous 50 ms p95; the point is to prove the
light palette's per-cell mapping does not make typing visible slower.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import statistics
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

BUDGET_P95_MS = 50.0


def launch(binary: Path, home: Path, cwd: Path, reply: bytes):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, 100, 30)
    transcript = bytearray()
    answered = False
    deadline = time.time() + 10
    while time.time() < deadline and b"Ask anything" not in transcript:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
            if not answered and b"\x1b]11;?" in transcript:
                os.write(master, reply)
                answered = True
        time.sleep(0.002)
    return pid, master, transcript


def sample(master, transcript: bytearray, char: bytes, count: int) -> list[float]:
    times = []
    for _ in range(count):
        marker = len(transcript)
        started = time.perf_counter()
        os.write(master, char)
        deadline = started + 1.0
        echoed = False
        while time.perf_counter() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
                if char in bytes(transcript[marker:]):
                    times.append((time.perf_counter() - started) * 1000)
                    echoed = True
                    break
            time.sleep(0.001)
        if not echoed:
            # A missing echo is a real latency failure, not a smaller sample.
            times.append(1000.0)
    return times


def run_case(binary: Path, reply: bytes, samples: int) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-palette-typing-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    pid, master, transcript = launch(binary, home, cwd, reply)
    try:
        times = sample(master, transcript, b"a", samples)
    finally:
        try:
            os.write(master, b"/quit\r")
        except OSError:
            pass
        time.sleep(0.2)
        try:
            os.close(master)
        except OSError:
            pass
        try:
            os.kill(pid, 9)
        except ProcessLookupError:
            pass
    times.sort()
    return {
        "samples": len(times),
        "p50_ms": round(statistics.median(times), 2) if times else None,
        "p95_ms": round(times[int(len(times) * 0.95) - 1], 2) if times else None,
        "max_ms": round(times[-1], 2) if times else None,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--samples", type=int, default=25)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    dark = run_case(binary, b"\x1b]11;rgb:0000/0000/0000\x1b\\", args.samples)
    light = run_case(binary, b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\", args.samples)
    evidence = Path(args.evidence_dir) / f"palette-typing-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks = [
        {"name": "dark_within_budget", "pass": dark["p95_ms"] is not None and dark["p95_ms"] <= BUDGET_P95_MS},
        {"name": "light_within_budget", "pass": light["p95_ms"] is not None and light["p95_ms"] <= BUDGET_P95_MS},
        {"name": "both_sampled", "pass": dark["samples"] == args.samples and light["samples"] == args.samples},
    ]
    failed = [check for check in checks if not check["pass"]]
    summary = {
        "binary": str(binary),
        "binary_identity": probe.binary_identity(binary),
        "dark": dark,
        "light": light,
        "budget_p95_ms": BUDGET_P95_MS,
        "checks": checks,
        "passed": not failed,
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
