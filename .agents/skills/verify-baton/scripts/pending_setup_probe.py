#!/usr/bin/env python3
"""Prove a failed trusted setup retries before the next turn's provider starts."""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from auto_delegate_probe import FAKE_CODEX  # noqa: E402
from tui_probe import binary_identity  # noqa: E402


def invoke(name: str, command: list[str], cwd: Path, env: dict[str, str], steps: list) -> tuple:
    result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True, timeout=120)
    step = {"name": name, "command": command, "cwd": str(cwd), "exit_code": result.returncode,
            "stdout": result.stdout, "stderr": result.stderr, "passed": False}
    steps.append(step)
    return result, step


def require(condition: bool, message: str) -> None:
    if not condition:
        raise RuntimeError(message)


def git(repo: Path, args: list[str], env: dict[str, str]) -> str:
    result = subprocess.run(["git", "-C", str(repo), *args], env=env, capture_output=True,
                            text=True, check=True, timeout=30)
    return result.stdout.strip()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-pending-setup-"))
    home, fake_bin, repo, no_hooks = (root / name for name in ("home", "bin", "repo", "no-hooks"))
    evidence = Path(args.evidence_dir) / f"pending-setup-probe-{int(time.time())}-{os.getpid()}"
    for directory in (home, fake_bin, repo, no_hooks, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    fail_once = root / "fail-once"
    identity = binary_identity(binary)
    summary = {
        "binary_path": str(binary),
        "version": identity["version"],
        "sha256": identity["sha256"],
        "git_head_provenance": {"source": identity["repo_commit"], "binary": identity["binary_commit"],
                                "binary_matches_source": identity["provenance_match"],
                                "probe_repo": None, "checkout": None},
        "marker_name_before": None,
        "marker_name_after": None,
        "steps": [],
    }
    steps = summary["steps"]
    passed, error = False, None
    try:
        gitconfig = root / "gitconfig"
        gitconfig.write_text("")
        env = os.environ.copy()
        env.update(BATON_HOME=str(home), CODEX_HOME=str(home / "codex"), NO_COLOR="1",
                   GIT_CONFIG_GLOBAL=str(gitconfig), GIT_CONFIG_NOSYSTEM="1",
                   GIT_AUTHOR_NAME="probe", GIT_AUTHOR_EMAIL="probe@example.com",
                   GIT_COMMITTER_NAME="probe", GIT_COMMITTER_EMAIL="probe@example.com",
                   PATH=f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}")
        (home / "codex").mkdir()

        git(repo, ["init", "-q", "-b", "main"], env)
        for item in (("core.hooksPath", str(no_hooks)), ("commit.gpgsign", "false")):
            git(repo, ["config", *item], env)
        (repo / "README.md").write_text("# pending setup probe\n")
        first = (f"test -f {shlex.quote(str(fail_once))} || "
                 f"{{ touch {shlex.quote(str(fail_once))}; exit 7; }}")
        (repo / "baton.json").write_text(
            json.dumps({"worktree": {"setup": [first, "printf retried > from-setup.txt"]}}) + "\n")
        git(repo, ["add", "."], env)
        git(repo, ["commit", "-qm", "init"], env)
        head = git(repo, ["rev-parse", "HEAD"], env)
        clean = git(repo, ["status", "--porcelain"], env) == ""
        summary["git_head_provenance"]["probe_repo"] = head
        steps.append({"name": "repo", "head": head, "clean": clean, "passed": clean})
        require(clean, "the probe repository is not clean")

        trust, trust_step = invoke(
            "trust", [str(binary), "project", "trust", str(repo), "--json"], root, env, steps)
        require(trust.returncode == 0, f"project trust failed: {trust.stderr}")
        require(json.loads(trust.stdout).get("trusted") is True, "project trust did not report trusted")
        trust_step["passed"] = True

        created, create_step = invoke(
            "create", [str(binary), "worktrees", "create", "retry probe", "--repo", str(repo), "--json"],
            root, env, steps)
        require(created.returncode != 0, "the first setup unexpectedly succeeded")
        value = json.loads(created.stdout)
        setup = value.get("setup", [])
        require(len(setup) == 1, f"expected one setup row: {setup!r}")
        require(setup[0].get("status") == "failed", f"setup status: {setup[0].get('status')!r}")
        folder, checkout = Path(value["path"]), Path(value["repositories"][0]["path"])
        require(folder.is_dir() and checkout.is_dir(), "task folder or checkout is missing")
        require(not (checkout / "from-setup.txt").exists(), "setup wrote its file before a retry")
        pending_dir = home / "pending-worktree-setup"
        pending = list(pending_dir.iterdir()) if pending_dir.is_dir() else []
        require(len(pending) == 1 and pending[0].is_file(), f"pending markers: {pending!r}")
        summary["marker_name_before"] = pending[0].name
        marker = json.loads(pending[0].read_text())
        require(Path(marker["worktree"]).resolve() == checkout.resolve(), "marker names another checkout")
        create_step.update(pending_files=[pending[0].name], setup_status="failed", passed=True)

        agent = FAKE_CODEX.replace(
            '    elif method == "turn/start":\n        turns += 1',
            '    elif method == "turn/start":\n'
            '        expected = os.environ.get("BATON_PROBE_SETUP_FILE")\n'
            '        if expected and (not Path(expected).is_file() or Path(expected).read_text() != "retried"):\n'
            '            send({"jsonrpc": "2.0", "id": request_id, "error": '
            '{"code": -32000, "message": "setup not retried"}})\n'
            '            continue\n'
            '        turns += 1',
        ).replace("import os\n", "import os\nfrom pathlib import Path\n", 1)
        fake_codex = fake_bin / "codex"
        fake_codex.write_text(agent)
        fake_codex.chmod(0o755)

        exec_env = dict(env)
        checkout_file = checkout / "from-setup.txt"
        exec_env["BATON_PROBE_SETUP_FILE"] = str(checkout_file)
        executed, exec_step = invoke(
            "exec", [str(binary), "--cwd", str(folder), "exec", "-p", "codex", "--no-handoff",
                     "--json", "hello"], root, exec_env, steps)
        require(executed.returncode == 0, f"exec failed: {executed.stderr}")
        result = json.loads(executed.stdout)
        require(result.get("ok") is True, f"exec was not ok: {result!r}")
        require(result.get("phase") == "completed", f"exec phase: {result.get('phase')!r}")
        content = checkout_file.read_text()
        require(content == "retried", f"setup file holds {content!r}")
        remaining = list(pending_dir.iterdir()) if pending_dir.is_dir() else []
        summary["marker_name_after"] = remaining[0].name if remaining else None
        require(not remaining, f"pending markers remain: {remaining!r}")
        summary["git_head_provenance"]["checkout"] = git(checkout, ["rev-parse", "HEAD"], env)
        require(summary["git_head_provenance"]["checkout"] == head, "checkout HEAD drifted")
        exec_step.update(turn_phase=result["phase"], setup_content=content, pending_files_after=[],
                         provider_saw_retried_setup=True, passed=True)
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        summary["passed"] = passed
        if error:
            summary["error"] = error
        evidence.mkdir(parents=True, exist_ok=True)
        summary_path = evidence / "summary.json"
        summary_path.write_text(json.dumps(summary, indent=2) + "\n")
        print(summary_path)
        if error:
            print(error, file=sys.stderr)
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
