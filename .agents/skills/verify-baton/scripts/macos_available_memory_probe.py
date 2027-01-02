#!/usr/bin/env python3
"""Prove baton doctor counts macOS free, purgeable, and file-backed pages."""

from __future__ import annotations

import argparse
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import binary_identity, unique_suffix  # noqa: E402

PAGE_SIZE = 16384
FREE = 1234
INACTIVE = 2000
SPECULATIVE = 10
PURGEABLE = 100
FILE_BACKED = 2500
EXPECTED = (FREE + PURGEABLE + FILE_BACKED) * PAGE_SIZE
OLD = (FREE + INACTIVE + SPECULATIVE) * PAGE_SIZE

VM_STAT = (
    f"Mach Virtual Memory Statistics: (page size of {PAGE_SIZE} bytes)\n"
    f"Pages free:                                {FREE}.\n"
    "Pages active:                              5000.\n"
    f"Pages inactive:                            {INACTIVE}.\n"
    f"Pages speculative:                          {SPECULATIVE}.\n"
    f"Pages purgeable:                            {PURGEABLE}.\n"
    f"File-backed pages:                         {FILE_BACKED}.\n"
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    if sys.platform != "darwin":
        summary = {
            "passed": True,
            "skipped": "requires macOS",
            "binary": binary_identity(binary),
        }
        print(json.dumps(summary, indent=2))
        return 0

    root = Path(tempfile.mkdtemp(prefix="baton-macos-memory-"))
    home = root / "home"
    bin_dir = root / "bin"
    home.mkdir()
    bin_dir.mkdir()
    fixture = root / "vm_stat.txt"
    fixture.write_text(VM_STAT)
    vm_stat = bin_dir / "vm_stat"
    vm_stat.write_text(f"#!/bin/sh\ncat '{fixture}'\n")
    vm_stat.chmod(vm_stat.stat().st_mode | stat.S_IXUSR)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    env["NO_COLOR"] = "1"
    result = subprocess.run(
        [str(binary), "doctor", "--json"],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
        check=False,
    )

    checks: dict[str, bool] = {
        "doctor exits cleanly": result.returncode == 0,
    }
    doctor = None
    resources = None
    available = None
    try:
        doctor = json.loads(result.stdout)
        if isinstance(doctor, dict):
            resources = doctor.get("resources")
        available = resources.get("memory_available_bytes") if isinstance(resources, dict) else None
    except json.JSONDecodeError:
        pass
    checks["doctor reports resources"] = isinstance(resources, dict)
    checks["available counts free, purgeable, and file-backed"] = available == EXPECTED
    checks["old inactive and speculative formula differs"] = EXPECTED != OLD and available != OLD

    evidence = Path(args.evidence_dir) / f"macos-available-memory-probe-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "doctor.json").write_text(result.stdout)
    (evidence / "doctor.stderr").write_text(result.stderr)
    (evidence / "vm_stat.txt").write_text(VM_STAT)
    summary = {
        "passed": all(checks.values()),
        "checks": checks,
        "expected_bytes": EXPECTED,
        "old_bytes": OLD,
        "available_bytes": available,
        "binary": binary_identity(binary),
        "exit_code": result.returncode,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
