#!/usr/bin/env python3
"""Prove `worktrees --restore` reruns a restored checkout's trusted setup."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(binary: Path, args: list[str], cwd: Path, env: dict[str, str]) -> str:
    result = subprocess.run(
        [str(binary), *args], cwd=cwd, env=env, capture_output=True, text=True
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"{' '.join(args)} failed: {result.stdout.strip()} {result.stderr.strip()}"
        )
    return result.stdout


def git(args: list[str], cwd: Path, env: dict[str, str]) -> None:
    result = subprocess.run(["git", *args], cwd=cwd, env=env, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {result.stderr.strip()}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-restore-setup-"))
    checks: dict[str, bool] = {}
    error = None
    record = {}
    try:
        home = root / "home"
        home.mkdir()
        repo = root / "repo"
        repo.mkdir()
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        git(["init", "-q", "-b", "main"], repo, env)
        git(["config", "user.email", "probe@example.com"], repo, env)
        git(["config", "user.name", "probe"], repo, env)
        (repo / "a.txt").write_text("a\n")
        (repo / "baton.json").write_text(
            json.dumps({"worktree": {"setup": ["printf setup > setup-ran"]}}) + "\n"
        )
        git(["add", "."], repo, env)
        git(["commit", "-qm", "init"], repo, env)
        run(binary, ["project", "trust", str(repo)], root, env)
        created = json.loads(
            run(
                binary,
                ["worktrees", "create", "Restore Task", "--repo", str(repo), "--json"],
                root,
                env,
            )
        )
        checkout = Path(created["repositories"][0]["path"])
        folder = Path(created["path"])
        checks["create runs setup"] = (checkout / "setup-ran").is_file()
        (checkout / "setup-ran").unlink()
        git(["worktree", "remove", "--force", str(checkout)], repo, env)
        restored = json.loads(
            run(binary, ["worktrees", "--restore", str(folder), "--json"], root, env)
        )
        checks["restore recreates the checkout"] = len(restored.get("restored", [])) == 1
        checks["restore runs setup"] = (checkout / "setup-ran").is_file()
        checks["restore reports completed"] = [
            row.get("status") for row in restored.get("setup", [])
        ] == ["completed"]
        record = {
            "restored": restored.get("restored"),
            "existing": restored.get("existing"),
            "setup": restored.get("setup"),
        }
    except Exception as failure:  # noqa: BLE001
        error = str(failure)
    finally:
        evidence = Path(args.evidence_dir) / f"task-folder-restore-setup-{int(time.time())}-{os.getpid()}"
        evidence.mkdir(parents=True, exist_ok=True)
        passed = error is None and len(checks) == 4 and all(checks.values())
        summary = {
            "checks": checks,
            "error": error,
            "record": record,
            "binary": probe.binary_identity(binary),
            "passed": passed,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "task-folder-restore-setup-latest.path").write_text(
            str(evidence)
        )
        shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
