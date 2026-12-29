#!/usr/bin/env python3
"""Clean a managed worktree from /worktrees and prove the TUI stays live."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

MODEL = "deepseek-ai/DeepSeek-V4.1-Flash-1017"
FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

native_id = f"fake-native-{os.getpid()}"
turns = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        turn_id = f"fake-turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {
            "threadId": native_id, "turnId": turn_id,
            "itemId": f"fake-message-{turns}", "delta": "WORKER_DONE"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id,
            "turn": {"id": turn_id, "status": "completed",
                     "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": "WORKER_DONE"}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--max-clean-ms", type=int, default=2000)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument(
        "--submodule",
        action="store_true",
        help="initialize a clean submodule in the managed worktree before cleanup",
    )
    modes.add_argument(
        "--paused",
        action="store_true",
        help="pause a rebase, prove forced and TUI cleanup keep it, then resolve and clean through the TUI",
    )
    modes.add_argument(
        "--submodule-paused",
        action="store_true",
        help="pause a cherry-pick in a submodule, prove forced and TUI cleanup keep it, then resolve and clean",
    )
    modes.add_argument(
        "--task-submodule-paused",
        action="store_true",
        help="pause a cherry-pick in a task-folder submodule, prove forced and TUI cleanup keep it, then resolve and clean",
    )
    modes.add_argument(
        "--teardown-paused",
        action="store_true",
        help="start a bisect in a teardown hook and prove forced and TUI cleanup recheck after teardown",
    )
    modes.add_argument(
        "--stale-error-paused",
        action="store_true",
        help="pause a rebase and corrupt the index so worktree status fails, prove forced CLI cleanup keeps it, then restore and clean",
    )
    modes.add_argument(
        "--missing-project",
        action="store_true",
        help="move the project folder and prove forced CLI cleanup keeps the worktree",
    )
    modes.add_argument(
        "--removal-guards",
        action="store_true",
        help="keep a same-size edit, hidden tracked edits, and a hidden untracked file through unforced cleanup, then clean through the TUI",
    )
    modes.add_argument(
        "--submodule-hidden-tracked",
        action="store_true",
        help="keep an assume-unchanged edit inside an initialized submodule through unforced cleanup, then clean through the TUI",
    )
    modes.add_argument(
        "--detached-commit",
        action="store_true",
        help="detach the managed worktree with an unheld commit, prove unforced TUI cleanup parks it on a free branch name, and keep the branch it collided with",
    )
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())

    home = Path(tempfile.mkdtemp(prefix="baton-cleanup-home-"))
    repo_parent = Path(tempfile.mkdtemp(prefix="baton-cleanup-repo-"))
    repo = repo_parent / "repo"
    repo.mkdir()
    fake_bin = Path(tempfile.mkdtemp(prefix="baton-cleanup-bin-"))
    submodule_source = Path(tempfile.mkdtemp(prefix="baton-cleanup-submodule-"))
    submodule_remote = Path(tempfile.mkdtemp(prefix="baton-cleanup-submodule-remote-"))
    marker = Path(tempfile.mkdtemp(prefix="baton-cleanup-marker-")) / "teardown.txt"
    evidence = Path(args.evidence_dir) / f"worktree-cleanup-tui-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    metrics: dict[str, object] = {"binary": binary}
    tui_pid = None
    master = None
    try:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX)
        agent.chmod(0o755)
        codex = fake_bin / "codex"
        codex.write_text("#!/bin/sh\nexec " + repr(sys.executable) + " " + repr(str(agent)) + " \"$@\"\n")
        codex.chmod(0o755)

        def git(*cmd: str) -> None:
            output = subprocess.run(["git", *cmd], cwd=repo, capture_output=True, text=True)
            assert output.returncode == 0, output.stderr

        git("init", "-q", "-b", "main")
        git("config", "user.email", "probe@example.com")
        git("config", "user.name", "probe")
        git("config", "commit.gpgsign", "false")
        (repo / "README.md").write_text("cleanup probe\n")
        teardown = [f"printf cleaned > {marker}"]
        if args.removal_guards:
            hidden_once = marker.parent / "hidden-once"
            teardown.append(
                f"if [ ! -f {hidden_once} ]; then printf once > {hidden_once}; git config status.showUntrackedFiles no; printf hidden > hidden-untracked.txt; fi"
            )
        if args.teardown_paused:
            pause_once = marker.parent / "pause-once"
            teardown.append(
                f"if [ ! -f {pause_once} ]; then printf once > {pause_once}; git bisect start; fi"
            )
        (repo / "baton.json").write_text(json.dumps({"worktree": {
            "setup": ["printf setup"],
            "teardown": teardown,
        }}))
        git("add", "README.md", "baton.json")
        git("commit", "-qm", "init")
        if (
            args.submodule
            or args.submodule_paused
            or args.task_submodule_paused
            or args.submodule_hidden_tracked
        ):
            source_git = ["git", "-C", str(submodule_source)]
            remote_git = ["git", "-C", str(submodule_remote)]
            for command in (
                ["init", "-q", "-b", "main"],
                ["config", "user.email", "probe@example.com"],
                ["config", "user.name", "probe"],
                ["config", "commit.gpgsign", "false"],
            ):
                subprocess.run([*source_git, *command], check=True, capture_output=True)
            (submodule_source / "sub.txt").write_text("submodule\n")
            subprocess.run([*source_git, "add", "sub.txt"], check=True, capture_output=True)
            subprocess.run(
                [*source_git, "commit", "-qm", "submodule init"],
                check=True,
                capture_output=True,
            )
            subprocess.run([*remote_git, "init", "--bare", "-q"], check=True, capture_output=True)
            subprocess.run(
                [*source_git, "remote", "add", "origin", str(submodule_remote)],
                check=True,
                capture_output=True,
            )
            subprocess.run(
                [*source_git, "push", "-q", "-u", "origin", "main"],
                check=True,
                capture_output=True,
            )
            git(
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                str(submodule_source),
                "deps/sub",
            )
            git("commit", "-qm", "add submodule")

        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
        trust = subprocess.run([binary, "project", "trust", str(repo), "--json"], env=env, cwd=repo, capture_output=True, text=True)
        assert trust.returncode == 0, trust.stderr
        if args.task_submodule_paused:
            created = subprocess.run(
                [
                    binary,
                    "worktrees",
                    "create",
                    "task-sub-paused",
                    "--repo",
                    str(repo),
                    "--branch",
                    "probe/task-sub-paused",
                    "--json",
                ],
                env=env,
                cwd=repo,
                capture_output=True,
                text=True,
                timeout=120,
            )
            assert created.returncode == 0, created.stderr[-2000:]
            record = json.loads(created.stdout)
            task_folder = Path(record["path"])
            assert len(record["repositories"]) == 1, record
            worktree = Path(record["repositories"][0]["path"])
            target = task_folder
            metrics["task_folder"] = str(task_folder)
        else:
            plan = home / "plan.json"
            plan.write_text(json.dumps({"tasks": [{"title": "say ok", "provider": "codex", "model": MODEL, "prompt": "say ok"}]}))
            run = subprocess.run(
                [binary, "--yolo", "-C", str(repo), "orchestrate", "--plan-file", str(plan), "--json", "cleanup probe"],
                env=env, cwd=repo, capture_output=True, text=True, timeout=120,
            )
            assert run.returncode == 0, run.stderr[-2000:]
            worktrees = [path for path in (home / "worktrees").glob("*/*") if path.is_dir()]
            assert len(worktrees) == 1, worktrees
            worktree = worktrees[0]
            target = worktree
        metrics["worktree"] = str(worktree)

        def git_at(
            cwd: Path, *command: str, check: bool = True
        ) -> subprocess.CompletedProcess[str]:
            result = subprocess.run(
                ["git", "-C", str(cwd), *command],
                capture_output=True,
                text=True,
            )
            if check:
                assert result.returncode == 0, result.stderr
            return result

        def git_path(cwd: Path, name: str) -> Path:
            result = git_at(cwd, "rev-parse", "--path-format=absolute", "--git-path", name)
            return Path(result.stdout.strip())

        if (
            args.submodule
            or args.submodule_paused
            or args.task_submodule_paused
            or args.submodule_hidden_tracked
        ):
            initialized = subprocess.run(
                [
                    "git",
                    "-C",
                    str(worktree),
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "update",
                    "--init",
                    "--recursive",
                ],
                capture_output=True,
                text=True,
            )
            assert initialized.returncode == 0, initialized.stderr
            metrics["submodule_initialized"] = (worktree / "deps/sub/.git").exists()

        def run_clean(cwd: Path, force: bool = True) -> dict[str, object]:
            command = [binary, "worktrees", "--clean"]
            if force:
                command.append("--force")
            command.append("--json")
            result = subprocess.run(
                command,
                env=env,
                cwd=cwd,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert result.returncode == 0, result.stderr[-2000:]
            return json.loads(result.stdout)

        def run_list(cwd: Path) -> dict[str, object]:
            result = subprocess.run(
                [binary, "worktrees", "--json"],
                env=env,
                cwd=cwd,
                capture_output=True,
                text=True,
                timeout=30,
            )
            assert result.returncode == 0, result.stderr[-2000:]
            return json.loads(result.stdout)

        if args.detached_commit:
            git_at(worktree, "config", "user.email", "probe@example.com")
            git_at(worktree, "config", "user.name", "probe")
            git_at(worktree, "config", "commit.gpgsign", "false")
            git_at(worktree, "checkout", "--detach")
            (worktree / "detached.txt").write_text("detached commit\n")
            git_at(worktree, "add", "detached.txt")
            git_at(worktree, "commit", "-qm", "detached commit")
            detached_sha = git_at(worktree, "rev-parse", "HEAD").stdout.strip()
            detached_seed = git_at(repo, "rev-parse", "HEAD").stdout.strip()
            detached_base = f"detached-{worktree.name}-{detached_sha[:7]}"
            git_at(repo, "branch", detached_base, detached_seed)
            metrics["detached_sha"] = detached_sha
            metrics["detached_seed"] = detached_seed
            metrics["detached_base_branch"] = detached_base
            listed_detached = run_list(repo)
            detached_row = next(
                row
                for row in listed_detached.get("worktrees", [])
                if row.get("path") == str(worktree)
            )
            metrics["detached_listed_branch"] = detached_row.get("branch")
            metrics["detached_listed_merged"] = detached_row.get("merged")
            metrics["detached_listed_dirty"] = detached_row.get("dirty")
            assert detached_row.get("branch") is None, detached_row
            assert detached_row.get("merged") is False, detached_row
            assert detached_row.get("dirty") is False, detached_row
            (evidence / "detached-list.json").write_text(
                json.dumps(listed_detached, indent=2)
            )

        if args.removal_guards:
            readme = worktree / "README.md"
            original = readme.read_text()
            edited = original.replace("cleanup probe", "cleanup PROBE")
            assert len(edited) == len(original)
            past = 1577836800
            os.utime(readme, (past, past))
            git_at(worktree, "update-index", "--refresh")
            git_at(worktree, "config", "core.checkStat", "minimal")
            git_at(worktree, "config", "core.trustctime", "false")
            # Git compares ctime in whole seconds here, so the edit must land in
            # a later second than the stat the refresh recorded.
            time.sleep(1.1)
            readme.write_text(edited)
            os.utime(readme, (past, past))
            metrics["hidden_stat_status"] = git_at(
                worktree, "status", "--porcelain"
            ).stdout
            assert metrics["hidden_stat_status"] == "", metrics["hidden_stat_status"]
            listed_stat = run_list(repo)
            metrics["hidden_stat_dirty"] = any(
                row.get("dirty") for row in listed_stat.get("worktrees", [])
            )
            assert metrics["hidden_stat_dirty"] is True, listed_stat
            started = time.time()
            refused_stat = run_clean(repo, force=False)
            metrics["hidden_stat_skip_ms"] = int((time.time() - started) * 1000)
            stat_reasons = [
                row.get("reason", "") for row in refused_stat.get("skipped", [])
            ]
            metrics["hidden_stat_reasons"] = stat_reasons
            metrics["hidden_stat_kept"] = readme.read_text() == edited
            metrics["hidden_stat_teardown_ran"] = marker.exists()
            assert metrics["hidden_stat_kept"] is True, refused_stat
            assert any("dirty" in reason for reason in stat_reasons), refused_stat
            assert metrics["hidden_stat_teardown_ran"] is False, "teardown ran on a dirty checkout"
            readme.write_text(original)
            git_at(worktree, "config", "--unset", "core.checkStat", check=False)
            git_at(worktree, "config", "--unset", "core.trustctime", check=False)

            git_at(worktree, "update-index", "--assume-unchanged", "README.md")
            readme.write_text(edited)
            metrics["hidden_tracked_status"] = git_at(
                worktree, "status", "--porcelain"
            ).stdout
            assert (
                metrics["hidden_tracked_status"] == ""
            ), metrics["hidden_tracked_status"]
            listed_tracked = run_list(repo)
            metrics["hidden_tracked_dirty"] = any(
                row.get("dirty") for row in listed_tracked.get("worktrees", [])
            )
            assert metrics["hidden_tracked_dirty"] is True, listed_tracked
            started = time.time()
            refused_tracked = run_clean(repo, force=False)
            metrics["hidden_tracked_skip_ms"] = int((time.time() - started) * 1000)
            tracked_reasons = [
                row.get("reason", "") for row in refused_tracked.get("skipped", [])
            ]
            metrics["hidden_tracked_reasons"] = tracked_reasons
            metrics["hidden_tracked_kept"] = (
                readme.exists() and readme.read_text() == edited
            )
            metrics["hidden_tracked_teardown_ran"] = marker.exists()
            assert metrics["hidden_tracked_kept"] is True, refused_tracked
            assert any(
                "dirty" in reason for reason in tracked_reasons
            ), refused_tracked
            assert (
                metrics["hidden_tracked_teardown_ran"] is False
            ), "teardown ran on an assume-unchanged edit"
            readme.write_text(original)
            git_at(worktree, "update-index", "--no-assume-unchanged", "README.md")
            git_at(worktree, "update-index", "--skip-worktree", "README.md")
            readme.write_text(edited)
            assert git_at(worktree, "status", "--porcelain").stdout == ""
            refused_skip = run_clean(repo, force=False)
            metrics["hidden_skip_worktree_reasons"] = [
                row.get("reason", "") for row in refused_skip.get("skipped", [])
            ]
            metrics["hidden_skip_worktree_kept"] = (
                readme.exists() and readme.read_text() == edited
            )
            assert metrics["hidden_skip_worktree_kept"] is True, refused_skip
            assert any(
                "dirty" in reason
                for reason in metrics["hidden_skip_worktree_reasons"]
            ), refused_skip
            readme.write_text(original)
            git_at(worktree, "update-index", "--no-skip-worktree", "README.md")
            (evidence / "hidden-tracked.json").write_text(
                json.dumps(refused_tracked, indent=2)
            )

            started = time.time()
            refused_hidden = run_clean(repo, force=False)
            metrics["hidden_untracked_skip_ms"] = int((time.time() - started) * 1000)
            hidden_reasons = [
                row.get("reason", "") for row in refused_hidden.get("skipped", [])
            ]
            metrics["hidden_untracked_reasons"] = hidden_reasons
            metrics["hidden_untracked_kept"] = (
                worktree / "hidden-untracked.txt"
            ).exists()
            metrics["hidden_untracked_teardown_ran"] = marker.exists()
            assert metrics["hidden_untracked_kept"] is True, refused_hidden
            assert any(
                "git worktree remove failed" in reason for reason in hidden_reasons
            ), refused_hidden
            assert metrics["hidden_untracked_teardown_ran"] is True, "teardown did not run"
            metrics["hidden_untracked_git_status"] = git_at(
                worktree, "status", "--porcelain"
            ).stdout
            assert metrics["hidden_untracked_git_status"] == "", metrics["hidden_untracked_git_status"]
            listed_hidden = run_list(repo)
            metrics["hidden_untracked_dirty"] = any(
                row.get("dirty") for row in listed_hidden.get("worktrees", [])
            )
            assert metrics["hidden_untracked_dirty"] is True, listed_hidden
            (worktree / "hidden-untracked.txt").unlink()
            git_at(worktree, "config", "status.showUntrackedFiles", "all")
            (evidence / "hidden-stat.json").write_text(json.dumps(refused_stat, indent=2))
            (evidence / "hidden-untracked.json").write_text(
                json.dumps(refused_hidden, indent=2)
            )

        if args.missing_project:
            moved = repo_parent / "repo-moved"
            repo.rename(moved)
            started = time.time()
            try:
                before = run_clean(repo_parent)
                metrics["missing_project_skip_ms"] = int((time.time() - started) * 1000)
                metrics["missing_project_reasons"] = [
                    row.get("reason", "") for row in before.get("skipped", [])
                ]
                metrics["missing_project_skipped"] = any(
                    "project folder is missing" in reason
                    for reason in metrics["missing_project_reasons"]
                )
                metrics["missing_project_kept"] = target.exists()
            finally:
                if moved.exists() and not repo.exists():
                    moved.rename(repo)
            started = time.time()
            after = run_clean(repo_parent)
            metrics["missing_project_remove_ms"] = int((time.time() - started) * 1000)
            metrics["missing_project_removed"] = len(after.get("removed", [])) == 1
            metrics["worktree_gone"] = not target.exists()
            metrics["teardown_marker"] = marker.exists() and marker.read_text() == "cleaned"
            (evidence / "missing-project-before.json").write_text(
                json.dumps(before, indent=2)
            )
            (evidence / "missing-project-after.json").write_text(
                json.dumps(after, indent=2)
            )
            (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
            (Path(args.evidence_dir) / "worktree-cleanup-tui-latest.path").write_text(
                str(evidence)
            )
            print(json.dumps(metrics))
            return 0 if (
                metrics.get("missing_project_skipped") is True
                and metrics.get("missing_project_kept") is True
                and metrics.get("missing_project_removed") is True
                and metrics.get("worktree_gone") is True
                and metrics.get("teardown_marker") is True
            ) else 1

        paused_label = None
        resolve_paused = None
        if args.paused or args.stale_error_paused:
            git_at(worktree, "config", "user.email", "probe@example.com")
            git_at(worktree, "config", "user.name", "probe")
            git_at(worktree, "config", "commit.gpgsign", "false")
            base = git_at(repo, "rev-parse", "HEAD").stdout.strip()
            repo_branch = git_at(repo, "branch", "--show-current").stdout.strip()
            worker_branch = git_at(worktree, "branch", "--show-current").stdout.strip()
            (worktree / "paused.txt").write_text("worker\n")
            git_at(worktree, "add", "paused.txt")
            git_at(worktree, "commit", "-qm", "worker pause")
            (repo / "paused.txt").write_text("main\n")
            git_at(repo, "add", "paused.txt")
            git_at(repo, "commit", "-qm", "main pause")
            conflict = git_at(worktree, "rebase", repo_branch, check=False)
            assert conflict.returncode != 0, conflict.stdout + conflict.stderr
            assert git_path(worktree, "rebase-merge").exists()
            paused_label = "paused rebase"
            index_path = None
            original_index = None
            if args.stale_error_paused:
                index_path = git_path(worktree, "index")
                original_index = index_path.read_bytes()
                index_path.write_bytes(b"not a git index\n")
                listed = run_list(repo)
                (evidence / "stale-error-list.json").write_text(
                    json.dumps(listed, indent=2)
                )
                metrics["stale_error_seen"] = any(
                    row.get("error") for row in listed.get("worktrees", [])
                )
                assert metrics["stale_error_seen"] is True, "corrupt index did not fail status"

            started = time.time()
            forced = run_clean(repo)
            metrics["force_paused_ms"] = int((time.time() - started) * 1000)
            force_reasons = [row.get("reason", "") for row in forced.get("skipped", [])]
            metrics["force_paused_seen"] = any(
                paused_label in reason for reason in force_reasons
            )
            metrics["force_paused_kept"] = target.exists()
            metrics["force_teardown_ran"] = marker.exists()
            metrics["force_teardown_gate"] = (
                metrics["force_teardown_ran"] is False
            )
            (evidence / "force-paused.json").write_text(json.dumps(forced, indent=2))
            assert metrics["force_paused_seen"] is True, forced
            assert metrics["force_paused_kept"] is True, forced
            assert metrics["force_teardown_gate"] is True, "teardown ran before pause"

            def resolve_paused() -> None:
                if index_path is not None and original_index is not None:
                    index_path.write_bytes(original_index)
                git_at(worktree, "rebase", "--abort")
                git_at(repo, "reset", "--hard", base)
                git_at(
                    repo,
                    "merge",
                    "--no-ff",
                    "-q",
                    worker_branch,
                    "-m",
                    "merge worker",
                )

            if args.stale_error_paused:
                resolve_paused()
                started = time.time()
                after = run_clean(repo)
                metrics["stale_error_recovered_ms"] = int((time.time() - started) * 1000)
                metrics["stale_error_removed"] = len(after.get("removed", [])) == 1
                metrics["worktree_gone"] = not target.exists()
                metrics["teardown_marker"] = (
                    marker.exists() and marker.read_text() == "cleaned"
                )
                (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
                (Path(args.evidence_dir) / "worktree-cleanup-tui-latest.path").write_text(
                    str(evidence)
                )
                print(json.dumps(metrics))
                return 0 if (
                    metrics.get("stale_error_seen") is True
                    and metrics.get("force_paused_seen") is True
                    and metrics.get("force_paused_kept") is True
                    and metrics.get("force_teardown_gate") is True
                    and metrics.get("stale_error_removed") is True
                    and metrics.get("worktree_gone") is True
                    and metrics.get("teardown_marker") is True
                ) else 1
        elif args.teardown_paused:
            started = time.time()
            forced = run_clean(repo)
            metrics["force_paused_ms"] = int((time.time() - started) * 1000)
            force_reasons = [row.get("reason", "") for row in forced.get("skipped", [])]
            paused_label = "paused bisect"
            metrics["force_paused_seen"] = any(
                paused_label in reason for reason in force_reasons
            )
            metrics["force_paused_kept"] = target.exists()
            metrics["force_teardown_ran"] = marker.exists()
            metrics["force_teardown_gate"] = (
                metrics["force_teardown_ran"] is True
            )
            (evidence / "force-paused.json").write_text(json.dumps(forced, indent=2))
            assert metrics["force_paused_seen"] is True, forced
            assert metrics["force_paused_kept"] is True, forced
            assert metrics["force_teardown_gate"] is True, "teardown did not run"
            git_at(worktree, "bisect", "reset")
            marker.unlink(missing_ok=True)
            pause_once.unlink(missing_ok=True)

            def resolve_paused() -> None:
                git_at(worktree, "bisect", "reset")
        elif args.submodule_paused or args.task_submodule_paused:
            submodule = worktree / "deps/sub"
            git_at(submodule, "config", "user.email", "probe@example.com")
            git_at(submodule, "config", "user.name", "probe")
            git_at(submodule, "config", "commit.gpgsign", "false")
            head = git_at(submodule, "rev-parse", "HEAD").stdout.strip()
            pick = git_at(submodule, "cherry-pick", head, check=False)
            assert pick.returncode != 0, pick.stdout + pick.stderr
            assert git_path(submodule, "CHERRY_PICK_HEAD").exists()
            paused_label = "paused cherry-pick"

            started = time.time()
            forced = run_clean(repo)
            metrics["force_paused_ms"] = int((time.time() - started) * 1000)
            force_reasons = [row.get("reason", "") for row in forced.get("skipped", [])]
            metrics["force_paused_seen"] = any(
                paused_label in reason for reason in force_reasons
            )
            metrics["force_paused_kept"] = target.exists()
            metrics["force_teardown_ran"] = marker.exists()
            metrics["force_teardown_gate"] = (
                metrics["force_teardown_ran"] is False
            )
            (evidence / "force-paused.json").write_text(json.dumps(forced, indent=2))
            assert metrics["force_paused_seen"] is True, forced
            assert metrics["force_paused_kept"] is True, forced
            assert metrics["force_teardown_gate"] is True, "teardown ran before pause"

            def resolve_paused() -> None:
                git_at(submodule, "cherry-pick", "--abort")
        elif args.submodule_hidden_tracked:
            submodule = worktree / "deps/sub"
            file = submodule / "sub.txt"
            original = file.read_text()
            edited = original.replace("submodule", "SUBMODULE")
            git_at(submodule, "update-index", "--assume-unchanged", "sub.txt")
            file.write_text(edited)
            metrics["submodule_hidden_status"] = git_at(
                submodule, "status", "--porcelain"
            ).stdout
            metrics["parent_status_with_submodule_hidden"] = git_at(
                worktree, "status", "--porcelain"
            ).stdout
            assert metrics["submodule_hidden_status"] == ""
            assert metrics["parent_status_with_submodule_hidden"] == ""
            started = time.time()
            refused = run_clean(repo, force=False)
            metrics["submodule_hidden_skip_ms"] = int((time.time() - started) * 1000)
            reasons = [row.get("reason", "") for row in refused.get("skipped", [])]
            metrics["submodule_hidden_reasons"] = reasons
            metrics["submodule_hidden_kept"] = (
                file.exists() and file.read_text() == edited
            )
            metrics["submodule_hidden_checkout_kept"] = target.exists()
            metrics["submodule_hidden_teardown_ran"] = marker.exists()
            assert metrics["submodule_hidden_kept"] is True, refused
            assert metrics["submodule_hidden_checkout_kept"] is True, refused
            assert any(
                reason.startswith("worktree cleanup refused:")
                and "submodule deps/sub" in reason
                and "tracked edits hidden from git status" in reason
                for reason in reasons
            ), refused
            assert (
                metrics["submodule_hidden_teardown_ran"] is False
            ), "teardown ran on a submodule hidden edit"
            (evidence / "submodule-hidden.json").write_text(
                json.dumps(refused, indent=2)
            )
            file.write_text(original)
            git_at(submodule, "update-index", "--no-assume-unchanged", "sub.txt")

        tui_pid, master = pty.fork()
        if tui_pid == 0:
            os.chdir(repo)
            os.execvpe(binary, [binary, "--yolo", "-C", str(repo)], env)
        set_size(master, 120, 36)
        transcript = bytearray()
        screen = Screen(120, 36)
        offset = 0
        decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

        def read_screen() -> str:
            nonlocal offset
            if offset < len(transcript):
                screen.feed(decoder.decode(bytes(transcript[offset:]), final=False))
                offset = len(transcript)
            return "\n".join(screen.lines())

        def wait(predicate, timeout: float) -> float | None:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump(master, 0.005, transcript)
                if predicate(read_screen()):
                    return time.time()
            return None

        assert wait(lambda text: "Ask anything" in text, 20) is not None, "composer missing"
        for character in "/worktrees":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        assert wait(lambda text: "worktrees |" in text, 10) is not None, "picker missing"
        os.write(master, b"c")
        pressed = time.time()
        cleaning = wait(lambda text: "cleaning " in text, args.max_clean_ms / 1000 + 2)
        metrics["cleaning_ms"] = int((cleaning - pressed) * 1000) if cleaning else None
        metrics["cleaning_seen"] = cleaning is not None
        (evidence / "screen-cleaning.txt").write_text(read_screen())
        if paused_label is not None:
            skipped = wait(
                lambda text: "skipped " in text and paused_label in text, 10
            )
            metrics["paused_skip_ms"] = int((skipped - pressed) * 1000) if skipped else None
            metrics["paused_skip_seen"] = skipped is not None
            metrics["paused_kept"] = target.exists()
            metrics["teardown_ran"] = marker.exists()
            metrics["teardown_gate"] = (
                metrics["teardown_ran"] is args.teardown_paused
            )
            (evidence / "screen-paused-skip.txt").write_text(read_screen())
            assert skipped is not None, read_screen()
            assert metrics["teardown_gate"] is True, "teardown ordering mismatch"
            resolve_paused()
            os.write(master, b"\x1b")
            assert wait(lambda text: "worktrees |" not in text, 5) is not None, "picker did not close"
            for character in "/worktrees":
                os.write(master, character.encode())
                pump(master, 0.005, transcript)
            os.write(master, b"\r")
            assert wait(
                lambda text: "worktrees |" in text and "| merged" in text, 10
            ) is not None, "refreshed picker missing"
            retry_pressed = time.time()
            os.write(master, b"c")
            removed = wait(lambda text: "removed " in text, 15)
            metrics["retry_removed_ms"] = (
                int((removed - retry_pressed) * 1000) if removed else None
            )
            metrics["removed_ms"] = int((removed - pressed) * 1000) if removed else None
            metrics["removed_seen"] = removed is not None
            metrics["worktree_gone"] = not target.exists()
            metrics["teardown_marker"] = marker.exists() and marker.read_text() == "cleaned"
            metrics["max_clean_ms"] = args.max_clean_ms
        else:
            os.write(master, b"p")
            responsive = wait(lambda text: "all projects" in text, 5)
            metrics["responsive_ms"] = int((responsive - pressed) * 1000) if responsive else None
            metrics["responsive_seen"] = responsive is not None
            removed = wait(lambda text: "removed " in text, 15)
            metrics["removed_ms"] = int((removed - pressed) * 1000) if removed else None
            metrics["removed_seen"] = removed is not None
            metrics["worktree_gone"] = not target.exists()
            metrics["teardown_marker"] = marker.exists() and marker.read_text() == "cleaned"
            metrics["max_clean_ms"] = args.max_clean_ms
        if args.detached_commit:
            preserved_name = f"{metrics['detached_base_branch']}-2"
            preserved = git_at(repo, "rev-parse", f"refs/heads/{preserved_name}", check=False)
            metrics["detached_preserved_branch"] = preserved_name
            metrics["detached_preserved_ok"] = (
                preserved.returncode == 0
                and preserved.stdout.strip() == metrics["detached_sha"]
            )
            metrics["detached_original_kept"] = (
                git_at(repo, "rev-parse", f"refs/heads/{metrics['detached_base_branch']}").stdout.strip()
                == metrics["detached_seed"]
            )
            metrics["detached_notice_seen"] = (
                "preserved detached commit" in read_screen()
                and preserved_name in read_screen()
            )
            assert metrics["detached_preserved_ok"] is True, preserved.stderr
            assert metrics["detached_original_kept"] is True
            assert metrics["detached_notice_seen"] is True, read_screen()
        (evidence / "screen-removed.txt").write_text(read_screen())
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        if master is not None:
            try:
                os.write(master, b"\x03")
                time.sleep(0.2)
            except OSError:
                pass
        if tui_pid is not None:
            reap(tui_pid, 5)
        for path in (home, repo_parent, fake_bin, marker.parent, submodule_source, submodule_remote):
            shutil.rmtree(path, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "worktree-cleanup-tui-latest.path").write_text(str(evidence))
    print(json.dumps(metrics))
    if paused_label is not None:
        ok = (
            metrics.get("cleaning_seen") is True
            and metrics.get("paused_skip_seen") is True
            and metrics.get("paused_kept") is True
            and metrics.get("teardown_gate") is True
            and metrics.get("removed_seen") is True
            and metrics.get("worktree_gone") is True
            and metrics.get("teardown_marker") is True
            and metrics.get("force_paused_seen") is True
            and metrics.get("force_paused_kept") is True
            and metrics.get("force_teardown_gate") is True
            and (
                not (args.submodule_paused or args.task_submodule_paused)
                or metrics.get("submodule_initialized") is True
            )
        )
    else:
        ok = (
            metrics.get("cleaning_seen") is True
            and metrics["cleaning_ms"] is not None
            and metrics["cleaning_ms"] <= args.max_clean_ms
            and metrics.get("responsive_seen") is True
            and metrics.get("removed_seen") is True
            and metrics.get("worktree_gone") is True
            and metrics.get("teardown_marker") is True
            and (
                not (args.submodule or args.submodule_hidden_tracked)
                or metrics.get("submodule_initialized") is True
            )
            and (
                not args.detached_commit
                or (
                    metrics.get("detached_listed_branch") is None
                    and metrics.get("detached_listed_merged") is False
                    and metrics.get("detached_listed_dirty") is False
                    and metrics.get("detached_preserved_ok") is True
                    and metrics.get("detached_original_kept") is True
                    and metrics.get("detached_notice_seen") is True
                )
            )
        )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
