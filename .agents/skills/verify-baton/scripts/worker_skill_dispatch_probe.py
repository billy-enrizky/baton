#!/usr/bin/env python3
"""Prove a protected role prefix cannot dispatch a skill and a task mention can."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

out = os.environ.get("BATON_PROBE_PROMPT_FILE")
payload = ""
for line in sys.stdin:
    payload = line
    if out:
        Path(out).write_text(payload)
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    if frame.get("type") == "user":
        break
print(json.dumps({
    "type": "result",
    "subtype": "success",
    "result": "done",
    "session_id": "fake-session",
    "is_error": False,
}))
'''


def run(
    binary: Path,
    project: Path,
    env: dict[str, str],
    prompt: str,
    offset: int | None,
) -> tuple[int, str, str]:
    run_env = env.copy()
    if offset is None:
        run_env.pop("BATON_SKILL_DISPATCH_FROM", None)
    else:
        run_env["BATON_SKILL_DISPATCH_FROM"] = str(offset)
    result = subprocess.run(
        [
            str(binary),
            "-C",
            str(project),
            "exec",
            "-p",
            "claude",
            "-m",
            "test-model",
            "--",
            prompt,
        ],
        env=run_env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    return result.returncode, result.stdout, result.stderr


def prompt_text(path: Path) -> str:
    payload = json.loads(path.read_text())
    for block in payload["message"]["content"]:
        if block.get("type") == "text":
            return block["text"]
    raise AssertionError("the fake harness received no text block")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-skill-dispatch-"))
    home, project, fakebin, claude_home = (
        root / "home",
        root / "project",
        root / "bin",
        root / "claude",
    )
    for path in (home, project, fakebin, claude_home):
        path.mkdir(parents=True)
    skill = project / ".claude" / "skills" / "demo" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: demo\n---\nRun the demo skill.\n")
    fake = fakebin / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    prompt_file = root / "prompt.json"
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        ANTHROPIC_API_KEY="probe-key",
        BATON_PROBE_PROMPT_FILE=str(prompt_file),
        PATH=f"{fakebin}:{env['PATH']}",
        NO_COLOR="1",
    )
    checks: dict[str, bool] = {}
    prefix = "Role policy mentions $demo only.\n\n"
    role_only = f"{prefix}Do the task."
    code, _, err = run(binary, project, env, role_only, len(prefix))
    checks["role-only exec exits"] = code == 0
    text = prompt_text(prompt_file)
    checks["role mention stays literal"] = not text.startswith("/demo ")
    checks["role text survives"] = "Role policy mentions $demo only." in text
    checks["error is quiet"] = "error" not in err.lower()

    task_mention = f"{prefix}Use $demo build the docs."
    code, _, _ = run(binary, project, env, task_mention, len(prefix))
    checks["task exec exits"] = code == 0
    text = prompt_text(prompt_file)
    checks["task mention dispatches"] = text.startswith("/demo ")
    checks["role text still present"] = "Role policy mentions $demo only." in text

    code, _, _ = run(binary, project, env, role_only, None)
    checks["unset offset exec exits"] = code == 0
    text = prompt_text(prompt_file)
    checks["unset offset keeps current behavior"] = text.startswith("/demo ")

    evidence = Path(args.evidence_dir) / f"skill-dispatch-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {"checks": checks, "passed": all(checks.values()), "evidence": str(evidence)}
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(checks))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
