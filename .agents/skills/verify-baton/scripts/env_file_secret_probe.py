#!/usr/bin/env python3
"""Prove baton secret check reads a configured envFile without printing it.

Unix only: the permission and symlink cases use POSIX file modes.
"""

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

KEY = "BATON_PROBE_ENV_FILE_KEY"
SECRET = "probe-secret-value-8f31"


def run_check(binary: Path, home: Path, cwd: Path, environment_key: str | None = None):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["HOME"] = str(home)
    env.pop(KEY, None)
    if environment_key is not None:
        env[KEY] = environment_key
    return subprocess.run(
        [str(binary), "secret", "check", "--json"],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )


def codex_row(result: subprocess.CompletedProcess[str]) -> dict:
    data = json.loads(result.stdout)
    return next(row for row in data["providers"] if row["provider"] == "codex")


def write_config(home: Path, env_path: Path | str) -> None:
    (home / "config.json").write_text(
        json.dumps(
            {
                "envFile": str(env_path),
                "codex": {"mode": "api", "apiKeyEnv": KEY},
            }
        )
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-env-file-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    private = root / "secrets.env"
    private.write_text(f"{KEY}={SECRET}\n")
    private.chmod(0o600)
    write_config(home, private)

    evidence = Path(args.evidence_dir) / f"env-file-secret-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    outputs: dict[str, str] = {}
    try:
        result = run_check(binary, home, project)
        outputs["private"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(
            (
                "private file wins after the environment",
                row["key_source"] == "env-file" and row["key_present"] is True,
            )
        )
        checks.append(("usable file has no warning", row["env_file_warning"] is None))
        checks.append(("file value never printed", SECRET not in outputs["private"]))

        result = run_check(binary, home, project, "environment-value")
        outputs["environment"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(("environment wins over the file", row["key_source"] == "environment"))
        checks.append(
            ("environment value never printed", "environment-value" not in outputs["environment"])
        )

        private.chmod(0o644)
        result = run_check(binary, home, project)
        outputs["shared"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(
            (
                "shared file is refused",
                row["key_source"] == "missing" and row["key_present"] is False,
            )
        )
        checks.append(
            (
                "shared file warning names permissions",
                "readable by other users" in (row["env_file_warning"] or ""),
            )
        )
        checks.append(("refused file never prints the value", SECRET not in outputs["shared"]))

        private.chmod(0o600)
        link = root / "link.env"
        link.symlink_to(private)
        write_config(home, link)
        result = run_check(binary, home, project)
        outputs["symlink"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(
            (
                "symlink is refused",
                row["key_source"] == "missing"
                and "symlink" in (row["env_file_warning"] or ""),
            )
        )

        write_config(home, root / "absent.env")
        result = run_check(binary, home, project)
        outputs["missing"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(
            (
                "missing file is silent",
                row["key_source"] == "missing" and row["env_file_warning"] is None,
            )
        )

        write_config(home, "secrets.env")
        result = run_check(binary, home, project)
        outputs["relative"] = result.stdout + result.stderr
        row = codex_row(result)
        checks.append(
            (
                "relative path is refused",
                row["key_source"] == "missing"
                and "absolute" in (row["env_file_warning"] or ""),
            )
        )
    finally:
        pass

    (evidence / "outputs.json").write_text(json.dumps(outputs, indent=2))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "env-file-secret-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
