#!/usr/bin/env python3
"""Prove a dirty checkout does not delay or hide a final-only harness reply."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import select
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

PROMPT = "hi"
FINAL_MARKER = "FINAL_ONLY_OK"
GIT_REPOSITORY_ENV = (
    "GIT_ALT_OBJECT_DIRECTORIES",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
)
FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def stamp(name):
    path = os.environ.get(f"BATON_PROBE_{name.upper()}_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))


native_id = f"fake-dirty-{os.getpid()}"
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
        stamp("turn_start")
        turn_id = "fake-dirty-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        stamp("final_emit")
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "final", "text": "FINAL_ONLY_OK"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=fixture_env(),
    )


def fixture_env() -> dict[str, str]:
    return {
        key: value
        for key, value in os.environ.items()
        if key not in GIT_REPOSITORY_ENV
    }


def prepare_repo(root: Path, files: int) -> Path:
    repo = root / "repo"
    for index in range(files):
        path = repo / "src" / f"d{index // 2000:03d}" / f"f{index:06d}.txt"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("x\n")
    (repo / "README.md").write_text("dirty checkpoint probe\n")
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    git(repo, "config", "commit.gpgsign", "false")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "init")
    (repo / "dirty.txt").write_text("checkpointed before the turn\n")
    return repo


def read_ns(path: Path) -> int | None:
    try:
        return int(path.read_text())
    except (OSError, ValueError):
        return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--repo", default=None, help="reuse an existing dirty git checkout")
    parser.add_argument("--files", type=int, default=20000)
    parser.add_argument("--max-ms", type=int, default=1000)
    parser.add_argument("--max-spinner-ms", type=int, default=500)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(json.dumps({"passed": False, "error": f"missing binary: {binary}"}))
        return 2

    temp = tempfile.TemporaryDirectory(
        ignore_cleanup_errors=True, prefix="baton-dirty-checkpoint-"
    )
    root = Path(temp.name)
    repo = Path(args.repo).resolve() if args.repo else prepare_repo(root, args.files)
    home = root / "home"
    shim = root / "bin"
    home.mkdir()
    shim.mkdir()
    agent = shim / "agent.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = shim / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    evidence = Path(args.evidence_dir) / f"dirty-checkpoint-sync-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)

    env = fixture_env()
    env.update(
        {
            "BATON_HOME": str(home),
            "PATH": f"{shim}{os.pathsep}{env.get('PATH', '')}",
            "TERM": "xterm-256color",
            "VISUAL": "/bin/true",
            "EDITOR": "/bin/true",
            "BATON_PROBE_TURN_START_FILE": str(root / "turn_start_at"),
            "BATON_PROBE_FINAL_EMIT_FILE": str(root / "final_emit_at"),
        }
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-m", "fake-model"],
            env,
        )
    set_size(master, 120, 36)
    transcript = bytearray()
    decoder = codecs.getincrementaldecoder("utf-8")("replace")
    screen = Screen(120, 36)

    def wait_for(needle: str, timeout: float) -> float | None:
        deadline = time.time() + timeout
        needle_bytes = needle.encode()
        while time.time() < deadline:
            data = b""
            try:
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    data = os.read(master, 65536)
            except OSError:
                return None
            if data:
                transcript.extend(data)
                screen.feed(decoder.decode(data))
            if needle_bytes in transcript:
                return time.time()
            time.sleep(0.01)
        return None

    try:
        if wait_for("Ask anything", 20) is None:
            raise RuntimeError("composer missing")
        for character in PROMPT:
            os.write(master, character.encode())
            time.sleep(0.005)
        sent = time.time()
        os.write(master, b"\r")
        spinner_seen = wait_for("Thinking", args.max_spinner_ms / 1000)
        final_seen = wait_for(FINAL_MARKER, args.timeout)
        turn_start_ns = read_ns(root / "turn_start_at")
        final_emit_ns = read_ns(root / "final_emit_at")
    finally:
        (evidence / "screen.txt").write_text("\n".join(screen.lines()) + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        temp.cleanup()

    metrics = {
        "files": args.files if args.repo is None else None,
        "repo": str(repo) if args.repo else None,
        "submit_to_harness_start_ms": int(turn_start_ns / 1_000_000 - sent * 1000)
        if turn_start_ns
        else None,
        "submit_to_final_ms": int((final_seen - sent) * 1000) if final_seen else None,
        "final_emit_to_screen_ms": int(final_seen * 1000 - final_emit_ns / 1_000_000)
        if final_seen and final_emit_ns
        else None,
        "spinner_ms": int((spinner_seen - sent) * 1000) if spinner_seen else None,
        "max_ms": args.max_ms,
        "max_spinner_ms": args.max_spinner_ms,
        "marker_in_prompt": FINAL_MARKER in PROMPT,
    }
    metrics["passed"] = (
        metrics["submit_to_harness_start_ms"] is not None
        and metrics["submit_to_harness_start_ms"] <= args.max_ms
        and metrics["submit_to_final_ms"] is not None
        and metrics["submit_to_final_ms"] <= args.max_ms
        and metrics["final_emit_to_screen_ms"] is not None
        and metrics["final_emit_to_screen_ms"] <= args.max_ms
        and metrics["spinner_ms"] is not None
        and metrics["spinner_ms"] <= args.max_spinner_ms
        and not metrics["marker_in_prompt"]
    )
    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "dirty-checkpoint-sync-latest.path").write_text(
        str(evidence)
    )
    print(json.dumps(metrics))
    return 0 if metrics["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
