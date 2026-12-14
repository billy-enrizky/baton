#!/usr/bin/env python3
"""Prove a turn holds the idle-sleep inhibitor and releases it after."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    print(json.dumps({
        "type": "stream_event",
        "session_id": "keep-awake",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "working "},
        },
    }), flush=True)
    time.sleep(2)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "working done",
        "session_id": "keep-awake",
        "usage": {"input_tokens": 1, "output_tokens": 2},
    }), flush=True)
    break
'''


def inhibitor_script(path: Path, log: Path) -> None:
    path.write_text(
        f"""#!/bin/sh
echo "start $$" >> '{log}'
trap 'echo "stop $$" >> '{log}'; exit 0' TERM
while :; do sleep 0.05; done
"""
    )
    path.chmod(0o755)


def run_tui(
    binary: Path,
    home: Path,
    project: Path,
    env: dict,
    evidence_dir: Path,
) -> dict:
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
            "--command",
            "hi",
            "--settle",
            "4",
            "--expect",
            "working done",
            "--evidence-dir",
            str(evidence_dir),
        ],
        capture_output=True,
        text=True,
        timeout=40,
        env=env,
    )
    if output.returncode != 0:
        raise RuntimeError(output.stdout + output.stderr)
    return json.loads(output.stdout)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-keep-awake-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    for path in (home, project, bin_dir, claude_home):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    log = root / "inhibitor.log"
    inhibitor = bin_dir / "inhibitor.sh"
    inhibitor_script(inhibitor, log)
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("keep awake probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
    project = project.resolve()
    base_env = {
        **os.environ,
        "HOME": str(home),
        "CLAUDE_CONFIG_DIR": str(claude_home),
        "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
        "TERM": "xterm-256color",
        "VISUAL": "/bin/true",
        "EDITOR": "/bin/true",
    }
    checks: dict[str, bool] = {}
    evidence_paths: list[str] = []
    error = None
    try:
        held = run_tui(
            binary,
            home,
            project,
            {**base_env, "BATON_KEEP_AWAKE_COMMAND": str(inhibitor)},
            Path(args.evidence_dir),
        )
        evidence_paths.append(held["evidence"])
        text = log.read_text() if log.exists() else ""
        starts = [line.split()[1] for line in text.splitlines() if line.startswith("start ")]
        stops = [line.split()[1] for line in text.splitlines() if line.startswith("stop ")]
        checks["turn showed the reply"] = held["passed"]
        checks["inhibitor started"] = len(starts) == 1
        checks["inhibitor stopped"] = stops == starts
        if starts:
            try:
                os.kill(int(starts[0]), 0)
                checks["inhibitor process is gone"] = False
            except ProcessLookupError:
                checks["inhibitor process is gone"] = True
            except PermissionError:
                checks["inhibitor process is gone"] = False
        else:
            checks["inhibitor process is gone"] = False

        log.unlink(missing_ok=True)
        disabled = run_tui(
            binary,
            home,
            project,
            {**base_env, "BATON_KEEP_AWAKE_COMMAND": ""},
            Path(args.evidence_dir),
        )
        evidence_paths.append(disabled["evidence"])
        checks["an empty override disables it"] = (
            disabled["passed"] and not log.exists()
        )
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    evidence = Path(args.evidence_dir) / f"keep-awake-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {
        "checks": checks,
        "error": error,
        "tui_evidence": evidence_paths,
        "binary": binary_identity(binary),
        "passed": error is None and len(checks) == 5 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "keep-awake-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
