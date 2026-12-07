#!/usr/bin/env python3
"""Prove a locked auto-memory policy reaches a Claude turn Baton starts."""

from __future__ import annotations

import argparse
import json
import os
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    path = os.environ.get("BATON_MEMORY_ENV_FILE")
    if path:
        Path(path).write_text(os.environ.get("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "missing"))
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "MEMORY_POLICY_OK",
        "session_id": "memory-policy-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


def fixture_env(root: Path) -> dict[str, str]:
    env = os.environ.copy()
    for key in list(env):
        if key.startswith("BATON_") or key.startswith("CLAUDE_CODE_"):
            env.pop(key, None)
    env["PATH"] = f"{root / 'bin'}{os.pathsep}{env.get('PATH', '')}"
    env["BATON_HOME"] = str(root / "home")
    env["CLAUDE_CONFIG_DIR"] = str(root / "claude")
    env["CODEX_HOME"] = str(root / "codex")
    env["BATON_MEMORY_ENV_FILE"] = str(root / "claude-auto-memory-env")
    env["TERM"] = "xterm-256color"
    return env


def write_fake(path: Path) -> None:
    path.write_text(FAKE_CLAUDE)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-memory-policy-turn-"))
    for name in ("home", "claude", "codex", "bin"):
        (root / name).mkdir()
    write_fake(root / "bin" / "claude")
    policy = root / "policy.json"
    policy.write_text(json.dumps({
        "schemaVersion": 1,
        "organization": "Example Corp",
        "settings": {"autoMemory": {"value": False, "locked": True}},
        "limits": {},
    }))
    env = fixture_env(root)
    env["BATON_POLICY_FILE"] = str(policy)
    completed = subprocess.run(
        [str(binary), "exec", "-p", "claude", "-m", "claude-test", "Reply briefly."],
        cwd=root,
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
        check=False,
    )
    env_file = Path(env["BATON_MEMORY_ENV_FILE"])
    observed = env_file.read_text() if env_file.exists() else "missing"
    checks = {
        "turn exited": completed.returncode == 0,
        "turn answered": "MEMORY_POLICY_OK" in completed.stdout,
        "policy reached the child": observed == "1",
    }
    evidence = Path(args.evidence_dir) / f"memory-policy-turn-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps({
        "checks": checks,
        "exit_code": completed.returncode,
        "observed_claude_auto_memory_env": observed,
        "stdout": completed.stdout,
        "stderr": completed.stderr,
        "binary": str(binary),
        "evidence": str(evidence),
    }, indent=2))
    latest = Path(args.evidence_dir) / "memory-policy-turn-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
