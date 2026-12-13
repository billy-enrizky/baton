#!/usr/bin/env python3
"""Measure warm startup from exec to the first composer frame in a real PTY.

The ledger budget is p50 under 250 ms and p95 under 500 ms. One launch warms
the store and page cache, then every sample starts a fresh PTY against the
same home and stops at the first screen that shows the composer. It spends no
model tokens.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import statistics
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def one_start(binary: Path, home: Path, cwd: Path, width: int, height: int, timeout: float):
    started = time.perf_counter()
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, width, height)
    transcript = bytearray()
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if "Ask anything" in screen_text(transcript, width, height):
            elapsed = (time.perf_counter() - started) * 1000.0
            return elapsed, pid, master, transcript
        time.sleep(0.002)
    raise TimeoutError("the composer did not render in time")


def quit_and_reap(pid: int, master: int, transcript: bytearray) -> None:
    try:
        os.write(master, b"/quit\r")
        probe.pump(master, 0.2, transcript)
    except OSError:
        pass
    try:
        probe.reap(pid, 5)
    except Exception:
        pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/baton")
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--budget-p50", type=float, default=250.0)
    parser.add_argument("--budget-p95", type=float, default=500.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-startup-frame-"))
    home, cwd = root / "home", root / "repo"
    home.mkdir()
    cwd.mkdir()
    samples: list[float] = []
    try:
        warm_ms, pid, master, transcript = one_start(
            binary, home, cwd, args.width, args.height, args.timeout
        )
        quit_and_reap(pid, master, transcript)
        for _ in range(args.samples):
            elapsed, pid, master, transcript = one_start(
                binary, home, cwd, args.width, args.height, args.timeout
            )
            samples.append(elapsed)
            quit_and_reap(pid, master, transcript)
        ordered = sorted(samples)
        p50 = statistics.median(ordered)
        index = min(len(ordered) - 1, max(0, round(0.95 * (len(ordered) - 1))))
        p95 = ordered[index]
        checks = {
            "warm launch": warm_ms > 0,
            "samples": len(samples) == args.samples,
            "p50 budget": p50 <= args.budget_p50,
            "p95 budget": p95 <= args.budget_p95,
        }
        passed = all(checks.values())
        evidence = Path(args.evidence_dir) / f"startup-frame-probe-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        summary = {
            "checks": checks,
            "passed": passed,
            "warm_ms": round(warm_ms, 2),
            "p50_ms": round(p50, 2),
            "p95_ms": round(p95, 2),
            "min_ms": round(min(ordered), 2),
            "max_ms": round(max(ordered), 2),
            "samples_ms": [round(value, 2) for value in samples],
            "budget_p50_ms": args.budget_p50,
            "budget_p95_ms": args.budget_p95,
            "binary": str(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if passed else 1
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
