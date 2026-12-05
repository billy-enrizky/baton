#!/usr/bin/env python3
"""Report a probe result only when at least two of three runs pass.

The sync probes measure wall-clock paint latency on a shared CI runner. One
scheduler stall can fail a single run while the product stays inside its
budget. This wrapper runs the probe three times, records every exit code, and
reports the first passing run only when two runs pass. It does not change the
probe's budget.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path


def load_runs(paths: list[Path]) -> list[dict]:
    runs = []
    for path in paths:
        exit_path = path.with_suffix(".exit")
        try:
            exit_code = int(exit_path.read_text().strip())
        except (OSError, ValueError):
            exit_code = 1
        try:
            payload = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            payload = None
        runs.append(
            {
                "file": str(path),
                "exit": exit_code,
                "passed": exit_code == 0 and payload is not None,
                "payload": payload,
            }
        )
    return runs


def combine(runs: list[dict]) -> tuple[dict, bool]:
    passing = [run for run in runs if run["passed"]]
    summary = {
        "runs": [
            {"file": run["file"], "exit": run["exit"], "passed": run["passed"]}
            for run in runs
        ],
        "passing": len(passing),
        "required": 2,
    }
    if len(passing) < 2:
        summary["reported"] = None
        return {"majority": summary}, False
    reported = passing[0]
    payload = reported["payload"]
    summary["reported"] = reported["file"]
    if isinstance(payload, dict):
        payload = dict(payload)
        payload["majority"] = summary
    else:
        payload = {"result": payload, "majority": summary}
    return payload, True


def self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="probe-majority-") as root:
        paths = []
        for index, code in enumerate((0, 1, 0), start=1):
            path = Path(root) / f"run{index}.json"
            path.write_text('{"ok": true}\n')
            path.with_suffix(".exit").write_text(f"{code}\n")
            paths.append(path)
        result, passed = combine(load_runs(paths))
        assert passed, result
        assert result["majority"]["passing"] == 2, result
        assert result["majority"]["reported"] == str(paths[0]), result

        paths[0].with_suffix(".exit").write_text("1\n")
        result, passed = combine(load_runs(paths))
        assert not passed, result
        assert result["majority"]["passing"] == 1, result
    print("probe majority self-test passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("runs", nargs="*", type=Path)
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if not args.runs or args.output is None:
        parser.error("--output and at least three run files are required")
    result, passed = combine(load_runs(args.runs))
    args.output.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    if not passed:
        print(
            f"probe majority failed: {result['majority']['passing']} of "
            f"{len(result['majority']['runs'])} runs passed, 2 required",
            file=sys.stderr,
        )
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
