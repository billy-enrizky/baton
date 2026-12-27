#!/usr/bin/env python3
"""Prove /profile skips a cooling profile, /new advances past it, and an early
reset snapshot clears the stored cooldown."""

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


FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "account/rateLimits/read":
        snapshot = {
            "primary": {
                "usedPercent": 20,
                "windowDurationMins": 300,
                "resetsAt": int(time.time()) + 3 * 3600,
            }
        }
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "rateLimits": snapshot,
                "rateLimitsByLimitId": {"codex": snapshot},
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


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
    reject: list[str] | None = None,
    env: dict[str, str] | None = None,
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
            *sum((["--reject", value] for value in (reject or [])), []),
            *(["--after-escape"] if escape_after else []),
            "--evidence-dir",
            str(evidence_dir),
        ],
        capture_output=True,
        text=True,
        timeout=30,
        env=env,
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

        # An early reset snapshot clears the stale cooldown row. Clear the
        # thread pin that /profile set above so the thread follows the active
        # work profile again.
        write_config(home)
        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute("DELETE FROM thread_profiles WHERE thread_id = ?", (thread_id,))
        connection.commit()
        connection.close()
        fake_bin = root / "bin"
        fake_bin.mkdir(parents=True, exist_ok=True)
        fake_codex = fake_bin / "codex"
        fake_codex.write_text(FAKE_CODEX)
        fake_codex.chmod(0o755)
        codex_home = root / "codex"
        codex_home.mkdir(parents=True, exist_ok=True)
        probe_env = {
            **os.environ,
            "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}",
            "CODEX_HOME": str(codex_home),
        }
        for key_name in ("CODEX_API_KEY", "OPENAI_API_KEY"):
            probe_env.pop(key_name, None)
        limits, limits_evidence = run_tui(
            binary,
            home,
            project,
            thread_id,
            "/limits",
            ["wait:1.5"],
            ["20% used"],
            Path(args.evidence_dir),
            escape_after=True,
            env=probe_env,
        )
        evidence_paths.append(str(limits_evidence))
        connection = sqlite3.connect(home / "baton.sqlite")
        remaining = connection.execute(
            "SELECT COUNT(*) FROM profile_cooldowns WHERE provider = 'codex' AND profile = 'work'"
        ).fetchone()[0]
        connection.close()
        checks["early reset cleared the stored cooldown"] = (
            limits["passed"] and remaining == 0
        )

        cleared, cleared_evidence = run_tui(
            binary,
            home,
            project,
            thread_id,
            "/profile codex",
            [],
            ["personal"],
            Path(args.evidence_dir),
            escape_after=True,
            reject=["cooling"],
        )
        evidence_paths.append(str(cleared_evidence))
        checks["picker no longer marks the profile cooling"] = cleared["passed"]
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
        "passed": error is None and len(checks) == 6 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "profile-cooldown-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
