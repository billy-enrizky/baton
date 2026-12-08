#!/usr/bin/env python3
"""Prove baton secret check runs a configured key command safely."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import binary_identity

KEY = "BATON_PROBE_COMMAND_KEY"
SECRET = "probe-command-secret-9c42"


def script(root: Path, name: str, body: str) -> Path:
    path = root / name
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)
    return path


def write_config(home: Path, command: Path, env_file: Path | None = None) -> None:
    entry = {"mode": "api", "apiKeyEnv": KEY, "apiKeyCommand": [str(command)]}
    data = {"codex": entry}
    if env_file is not None:
        data["envFile"] = str(env_file)
    (home / "config.json").write_text(json.dumps(data))


def check(binary: Path, home: Path, cwd: Path, environment_key: str | None = None):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["HOME"] = str(home)
    env.pop(KEY, None)
    if environment_key is not None:
        env[KEY] = environment_key
    started = time.time()
    result = subprocess.run(
        [str(binary), "secret", "check", "--json"],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )
    return result, time.time() - started


def codex_row(result: subprocess.CompletedProcess[str]) -> dict:
    data = json.loads(result.stdout)
    return next(row for row in data["providers"] if row["provider"] == "codex")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-secret-command-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    ok = script(root, "ok.sh", f"printf '%s' '{SECRET}'")
    fail = script(root, "fail.sh", f"printf '%s'; exit 4" % SECRET)
    empty = script(root, "empty.sh", "true")
    multi = script(root, "multi.sh", "printf 'one\\ntwo\\n'")
    slow = script(root, "slow.sh", "sleep 8; printf '%s'" % SECRET)
    logged = script(root, "logged.sh", f"printf x >> {root / 'ran'}; printf '%s'" % SECRET)

    evidence = Path(args.evidence_dir) / f"secret-command-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    outputs: dict[str, str] = {}

    write_config(home, ok)
    result, _ = check(binary, home, project)
    outputs["ok"] = result.stdout + result.stderr
    row = codex_row(result)
    checks.append(("configured command supplies the key", row["key_source"] == "command" and row["key_present"] is True))
    checks.append(("successful command has no warning", row["command_warning"] is None))
    checks.append(("command value never printed", SECRET not in outputs["ok"]))

    write_config(home, fail)
    result, _ = check(binary, home, project)
    outputs["fail"] = result.stdout + result.stderr
    row = codex_row(result)
    warning = row["command_warning"] or ""
    checks.append(("failed command is missing", row["key_source"] == "missing" and row["key_present"] is False))
    checks.append(("failure names the exit code", "exited 4" in warning))
    checks.append(("failed output never printed", SECRET not in outputs["fail"] and SECRET not in warning))

    write_config(home, empty)
    result, _ = check(binary, home, project)
    row = codex_row(result)
    checks.append(("empty output is refused", "no value" in (row["command_warning"] or "")))

    write_config(home, multi)
    result, _ = check(binary, home, project)
    row = codex_row(result)
    checks.append(("multi-line output is refused", "more than one line" in (row["command_warning"] or "")))

    write_config(home, slow)
    result, elapsed = check(binary, home, project)
    row = codex_row(result)
    checks.append(("slow command times out", "timed out" in (row["command_warning"] or "")))
    checks.append(("timeout stays within the bound", elapsed < 8.0))

    write_config(home, logged)
    result, _ = check(binary, home, project, "environment-value")
    outputs["environment"] = result.stdout + result.stderr
    row = codex_row(result)
    checks.append(("environment wins over the command", row["key_source"] == "environment"))
    checks.append(("environment skips the command", not (root / "ran").exists()))
    checks.append(("environment value never printed", "environment-value" not in outputs["environment"]))

    env_file = root / "secrets.env"
    env_file.write_text(f"{KEY}=env-file-value\n")
    env_file.chmod(0o600)
    write_config(home, logged, env_file)
    result, _ = check(binary, home, project)
    row = codex_row(result)
    checks.append(("env file wins over the command", row["key_source"] == "env-file"))
    checks.append(("env file skips the command", not (root / "ran").exists()))

    (evidence / "outputs.json").write_text(json.dumps(outputs, indent=2))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "secret-command-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
