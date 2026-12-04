#!/usr/bin/env python3
"""Prove two real config writers keep both changes.

Each iteration writes a large valid config, starts `baton default codex` and
`baton auth claude subscription` at the same time, then checks that both keys
and the untouched keymap survived. A stale load would drop one writer's key.
"""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import time
from pathlib import Path


ENTRIES = 20_000


def run_once(binary: str) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-config-lease-"))
    try:
        config = {"keymap": {f"action-{n}": "ctrl+x" for n in range(ENTRIES)}}
        (home / "config.json").write_text(json.dumps(config))
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        first = subprocess.Popen(
            [binary, "default", "codex"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        second = subprocess.Popen(
            [binary, "auth", "claude", "subscription"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        first_out, first_err = first.communicate(timeout=60)
        second_out, second_err = second.communicate(timeout=60)
        after = json.loads((home / "config.json").read_text())
        checks = {
            "first_exit": first.returncode == 0,
            "second_exit": second.returncode == 0,
            "default_provider": after.get("defaultProvider") == "codex",
            "claude_mode": (after.get("claude") or {}).get("mode") == "subscription",
            "keymap_preserved": len(after.get("keymap") or {}) == ENTRIES,
        }
        return {
            "checks": checks,
            "passed": all(checks.values()),
            "first_stderr": first_err[-300:],
            "second_stderr": second_err[-300:],
        }
    finally:
        shutil.rmtree(home, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--iterations", type=int, default=5)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=__import__("sys").stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"config-lease-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    runs = [run_once(binary) for _ in range(args.iterations)]
    result = {
        "iterations": args.iterations,
        "entries": ENTRIES,
        "runs": runs,
        "passed": all(run["passed"] for run in runs),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
