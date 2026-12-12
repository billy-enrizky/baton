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

MODEL = "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"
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
    parser.add_argument(
        "--submodule",
        action="store_true",
        help="initialize a clean submodule in the managed worktree before cleanup",
    )
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())

    home = Path(tempfile.mkdtemp(prefix="baton-cleanup-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-cleanup-repo-"))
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
        (repo / "baton.json").write_text(json.dumps({"worktree": {
            "setup": ["printf setup"],
            "teardown": [f"printf cleaned > {marker}"],
        }}))
        git("add", "README.md", "baton.json")
        git("commit", "-qm", "init")
        if args.submodule:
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
        env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
        trust = subprocess.run([binary, "project", "trust", str(repo), "--json"], env=env, cwd=repo, capture_output=True, text=True)
        assert trust.returncode == 0, trust.stderr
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
        metrics["worktree"] = str(worktree)
        if args.submodule:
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
        (evidence / "screen-cleaning.txt").write_text(read_screen())
        os.write(master, b"p")
        responsive = wait(lambda text: "all projects" in text, 5)
        metrics["responsive_ms"] = int((responsive - pressed) * 1000) if responsive else None
        metrics["responsive_seen"] = responsive is not None
        removed = wait(lambda text: "removed " in text, 15)
        metrics["removed_ms"] = int((removed - pressed) * 1000) if removed else None
        metrics["cleaning_seen"] = cleaning is not None
        metrics["removed_seen"] = removed is not None
        metrics["worktree_gone"] = not worktree.exists()
        metrics["teardown_marker"] = marker.exists() and marker.read_text() == "cleaned"
        metrics["max_clean_ms"] = args.max_clean_ms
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
        for path in (home, repo, fake_bin, marker.parent, submodule_source, submodule_remote):
            shutil.rmtree(path, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "worktree-cleanup-tui-latest.path").write_text(str(evidence))
    print(json.dumps(metrics))
    ok = (
        metrics.get("cleaning_seen") is True
        and metrics["cleaning_ms"] is not None
        and metrics["cleaning_ms"] <= args.max_clean_ms
        and metrics.get("responsive_seen") is True
        and metrics.get("removed_seen") is True
        and metrics.get("worktree_gone") is True
        and metrics.get("teardown_marker") is True
        and (not args.submodule or metrics.get("submodule_initialized") is True)
    )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
