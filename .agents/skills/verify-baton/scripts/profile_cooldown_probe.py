#!/usr/bin/env python3
"""Prove /profile skips a cooling profile and /new advances past it."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402

CONFIG = {
    "profiles": {
        "codex": {
            "personal": {"mode": "subscription"},
            "work": {"mode": "api", "apiKeyEnv": "PROFILE_KEY"},
        }
    },
    "activeProfiles": {"codex": "work"},
}


def write_config(home: Path) -> Path:
    path = home / "config.json"
    path.write_text(json.dumps(CONFIG, indent=2) + "\n")
    return path


def run_tui(
    binary: Path,
    home: Path,
    project: Path,
    thread_id: str,
    command: str,
    keys: list[str],
    expect: list[str],
    evidence_dir: Path,
    escape_after: bool = False,
) -> tuple[dict, Path]:
    output = subprocess.run(
        [
            sys.executable,
            str(HERE / "tui_probe.py"),
            "--binary",
            str(binary),
            "--home",
            str(home),
            "--cwd",
            str(project),
            "--arg=-p",
            "--arg=codex",
            "--arg=-t",
            f"--arg={thread_id}",
            "--command",
            command,
            *sum((["--key", key] for key in keys), []),
            *sum((["--expect", value] for value in expect), []),
            *(["--after-escape"] if escape_after else []),
            "--evidence-dir",
            str(evidence_dir),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if output.returncode != 0:
        raise RuntimeError(output.stdout + output.stderr)
    summary = json.loads(output.stdout)
    return summary, Path(summary["evidence"])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-profile-cooldown-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    checks: dict[str, bool] = {}
    evidence_paths: list[str] = []
    error = None
    try:
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
        subprocess.run(
            ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
        )
        subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
        (project / "README.md").write_text("profile cooldown probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
        project = project.resolve()
        config_path = write_config(home)
        env = {**os.environ, "BATON_HOME": str(home)}
        subprocess.run(
            [str(binary), "new", "-p", "codex", "-C", str(project), "cooldown"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        listed = subprocess.run(
            [str(binary), "threads", "-C", str(project), "--json"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        thread_id = json.loads(listed.stdout)[0]["thread_id"]
        until = (datetime.now(timezone.utc) + timedelta(hours=2)).isoformat().replace(
            "+00:00", "Z"
        )
        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute(
            "INSERT INTO profile_cooldowns (provider, profile, until, updated_at) VALUES ('codex', 'work', ?, ?)",
            (until, datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")),
        )
        connection.commit()
        connection.close()

        label, label_evidence = run_tui(
            binary,
            home,
            project,
            thread_id,
            "/profile codex",
            [],
            ["cooling", "personal"],
            Path(args.evidence_dir),
            escape_after=True,
        )
        evidence_paths.append(str(label_evidence))
        checks["picker labeled the cooling row"] = label["passed"]

        write_config(home)
        applied, applied_evidence = run_tui(
            binary,
            home,
            project,
            thread_id,
            "/profile codex",
            ["wait:1.2", "enter"],
            ["profile set to personal"],
            Path(args.evidence_dir),
        )
        evidence_paths.append(str(applied_evidence))
        applied_config = json.loads(config_path.read_text())
        checks["picker applied the next profile"] = (
            applied["passed"]
            and applied_config.get("activeProfiles", {}).get("codex") == "personal"
        )

        write_config(home)
        advanced, advanced_evidence = run_tui(
            binary,
            home,
            project,
            thread_id,
            "/new",
            [],
            ["Ask anything"],
            Path(args.evidence_dir),
        )
        evidence_paths.append(str(advanced_evidence))
        advanced_config = json.loads(config_path.read_text())
        checks["new thread used the next profile"] = (
            advanced["passed"]
            and advanced_config.get("activeProfiles", {}).get("codex") == "personal"
        )

        write_config(home)
        cli = subprocess.run(
            [str(binary), "new", "-p", "codex", "-C", str(project), "cli advance"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        cli_config = json.loads(config_path.read_text())
        checks["cli new used the next profile"] = (
            "cooling; using personal for new threads" in cli.stdout
            and cli_config.get("activeProfiles", {}).get("codex") == "personal"
        )
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    evidence = Path(args.evidence_dir) / f"profile-cooldown-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {
        "checks": checks,
        "error": error,
        "tui_evidence": evidence_paths,
        "binary": binary_identity(binary),
        "passed": error is None and len(checks) == 4 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "profile-cooldown-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
