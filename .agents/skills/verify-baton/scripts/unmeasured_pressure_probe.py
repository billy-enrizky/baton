#!/usr/bin/env python3
"""Prove baton reports unmeasured host pressure as unknown, not calm."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import binary_identity, unique_suffix  # noqa: E402

PAGE_SIZE = 16384
FREE_PAGES = 100000
READABLE_BYTES = FREE_PAGES * PAGE_SIZE
READABLE = (
    f"Mach Virtual Memory Statistics: (page size of {PAGE_SIZE} bytes)\n"
    f"Pages free:                               {FREE_PAGES}.\n"
    "Pages active:                              5000.\n"
    "Pages purgeable:                              0.\n"
    "File-backed pages:                            0.\n"
)
UNREADABLE = "#!/bin/sh\nexit 1\n"
LEVEL_RANK = {"none": 0, "unknown": 1, "elevated": 2, "severe": 3}


def worst_level(levels: list[str | None]) -> str | None:
    present = [level for level in levels if level in LEVEL_RANK]
    if not present:
        return None
    return max(present, key=LEVEL_RANK.__getitem__)


def stub_vm_stat(bin_dir: Path, body: str) -> None:
    vm_stat = bin_dir / "vm_stat"
    vm_stat.write_text(body)
    vm_stat.chmod(vm_stat.stat().st_mode | stat.S_IXUSR)


def run_doctor(binary: Path, home: Path, bin_dir: Path) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    env["NO_COLOR"] = "1"
    return subprocess.run(
        [str(binary), "doctor", "--json"],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
        check=False,
    )


def parse_doctor(result: subprocess.CompletedProcess) -> dict | None:
    try:
        value = json.loads(result.stdout)
    except json.JSONDecodeError:
        return None
    return value if isinstance(value, dict) else None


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

    root = Path(tempfile.mkdtemp(prefix="baton-unmeasured-pressure-"))
    try:
        unread_bin = root / "unread-bin"
        read_bin = root / "read-bin"
        unread_bin.mkdir()
        read_bin.mkdir()
        stub_vm_stat(unread_bin, UNREADABLE)
        stub_vm_stat(read_bin, f"#!/bin/sh\ncat <<'VM_STAT'\n{READABLE}VM_STAT\n")
        unread_home = root / "unread-home"
        read_home = root / "read-home"
        unread_home.mkdir()
        read_home.mkdir()

        unread = run_doctor(binary, unread_home, unread_bin)
        unread_doctor = parse_doctor(unread) or {}
        unread_resources = unread_doctor.get("resources")
        unread_pressure = unread_doctor.get("pressure")
        if not isinstance(unread_resources, dict):
            unread_resources = {}
        if not isinstance(unread_pressure, dict):
            unread_pressure = {}

        readable = run_doctor(binary, read_home, read_bin)
        readable_doctor = parse_doctor(readable) or {}
        readable_resources = readable_doctor.get("resources")
        readable_pressure = readable_doctor.get("pressure")
        if not isinstance(readable_resources, dict):
            readable_resources = {}
        if not isinstance(readable_pressure, dict):
            readable_pressure = {}

        unread_disk_level = unread_resources.get("disk_level")
        expected_unread_worst = worst_level(
            [
                unread_resources.get("memory_level"),
                unread_disk_level,
                unread_resources.get("cpu_level"),
            ]
        )
        checks: dict[str, bool] = {
            "unread doctor exits cleanly": unread.returncode == 0,
            "unread memory sample is absent": unread_resources.get("memory_available_bytes") is None,
            "unread memory level is unknown": unread_resources.get("memory_level") == "unknown",
            "unread worst level follows the measured kinds": unread_resources.get(
                "worst_level"
            )
            == expected_unread_worst,
            "unread resources report a cpu level": unread_resources.get("cpu_level")
            in ("none", "elevated", "severe"),
            "unread pressure memory level is unknown": unread_pressure.get("memory_level")
            == "unknown",
            "unread pressure has no memory since": unread_pressure.get("memory_since") is None,
            "unread pressure never reads calm": unread_resources.get("memory_level") != "none",
            "unread cpu stays measured": unread_pressure.get("cpu_level")
            in ("none", "elevated", "severe"),
            "readable doctor exits cleanly": readable.returncode == 0,
            "readable memory sample is counted": readable_resources.get("memory_available_bytes")
            == READABLE_BYTES,
            "readable memory level stays graded": readable_resources.get("memory_level")
            in ("none", "elevated", "severe"),
            "readable pressure memory level stays graded": readable_pressure.get("memory_level")
            in ("none", "elevated", "severe"),
        }

        evidence = Path(args.evidence_dir) / f"unmeasured-pressure-probe-{unique_suffix()}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "doctor-unread.json").write_text(unread.stdout)
        (evidence / "doctor-unread.stderr").write_text(unread.stderr)
        (evidence / "doctor-readable.json").write_text(readable.stdout)
        (evidence / "doctor-readable.stderr").write_text(readable.stderr)

        env = os.environ.copy()
        env["PATH"] = f"{unread_bin}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        status = subprocess.run(
            [
                sys.executable,
                str(Path(__file__).resolve().parent / "tui_probe.py"),
                "--binary",
                str(binary),
                "--home",
                str(unread_home),
                "--command",
                "/status",
                "--expect",
                "memory unavailable",
                "--warmup",
                "6",
                "--settle",
                "1",
                "--evidence-dir",
                str(evidence / "status-tui"),
            ],
            capture_output=True,
            text=True,
            env=env,
            timeout=120,
            check=False,
        )
        try:
            status_summary = json.loads(status.stdout)
        except json.JSONDecodeError:
            status_summary = {}
        checks["status screen shows memory unavailable"] = (
            status.returncode == 0 and bool(status_summary.get("passed", False))
        )
        (evidence / "status-tui.stdout").write_text(status.stdout)
        (evidence / "status-tui.stderr").write_text(status.stderr)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "passed": all(checks.values()),
        "checks": checks,
        "unread_memory_level": unread_resources.get("memory_level"),
        "unread_disk_level": unread_disk_level,
        "unread_cpu_level": unread_resources.get("cpu_level"),
        "unread_worst_level": unread_resources.get("worst_level"),
        "expected_unread_worst_level": expected_unread_worst,
        "unread_pressure_memory_level": unread_pressure.get("memory_level"),
        "readable_memory_level": readable_resources.get("memory_level"),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
