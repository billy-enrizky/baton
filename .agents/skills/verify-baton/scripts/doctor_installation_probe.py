#!/usr/bin/env python3
"""Prove doctor names a shadowing baton and stays quiet for the path copy."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def run_doctor(binary: Path, home: Path, path_dir: Path) -> dict:
    env = dict(os.environ)
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{path_dir}{os.pathsep}{env.get('PATH', '')}"
    result = subprocess.run(
        [str(binary), "doctor", "--json"],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
    )
    if result.returncode != 0:
        raise SystemExit(f"doctor failed: {result.returncode}\n{result.stderr}")
    return json.loads(result.stdout)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    checks: dict[str, bool] = {}
    with tempfile.TemporaryDirectory(prefix="baton-doctor-install-") as raw:
        root = Path(raw)
        home = root / "home"
        shadow_dir = root / "shadow"
        same_dir = root / "same"
        for path in (home, shadow_dir, same_dir):
            path.mkdir(parents=True)
        shadow = shadow_dir / "baton"
        shadow.write_text("#!/bin/sh\necho 'baton 0.0.1'\n")
        shadow.chmod(0o755)
        (same_dir / "baton").symlink_to(binary)

        shadowed = run_doctor(binary, home, shadow_dir)
        checks["shadowed flag"] = shadowed["install"]["shadowed"] is True
        checks["shadow path"] = Path(shadowed["install"]["on_path"]) == shadow
        checks["current path"] = Path(shadowed["install"]["executable"]).resolve() == binary
        warning = " ".join(shadowed.get("warnings", []))
        checks["warning names both"] = (
            str(shadow) in warning and str(binary) in warning
        )

        same = run_doctor(binary, home, same_dir)
        checks["same inode is current"] = same["install"]["shadowed"] is False
        checks["same warning absent"] = "baton on PATH is" not in " ".join(
            same.get("warnings", [])
        )

    stamp = int(time.time())
    out_dir = Path(args.evidence_dir) / f"doctor-installation-{stamp}"
    out_dir.mkdir(parents=True, exist_ok=True)
    summary = {"checks": checks, "passed": all(checks.values())}
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps({**summary, "evidence": str(out_dir)}))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
