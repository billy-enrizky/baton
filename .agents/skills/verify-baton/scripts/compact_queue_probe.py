#!/usr/bin/env python3
"""Prove /compact chosen during a live turn waits for the turn to finish.

The fake Codex app server streams one delta, then waits for a release file
before completing its turn. The probe selects Native Codex compaction while the
turn is live, checks the queue notice and that no compaction request was sent
yet, releases the turn, and checks the compaction request arrives after the
turn started and completes.
"""

from __future__ import annotations

import argparse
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

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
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

log = Path(os.environ["BATON_COMPACT_QUEUE_LOG"])
release_dir = os.environ.get("BATON_PROBE_RELEASE_DIR")


def send(value):
    print(json.dumps(value), flush=True)


def record(method, params):
    with log.open("a") as handle:
        handle.write(json.dumps({"method": method, "params": params}) + "\n")


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    record(method, params)
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn_id = "turn-" + str(os.getpid())
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "native-t1",
                "turnId": turn_id,
                "itemId": "m-live",
                "delta": "LIVE_COMPACT_PROBE",
            },
        })
        if release_dir:
            Path(release_dir, f"live-{os.getpid()}.ready").write_text("ready")
            release = Path(release_dir, "release")
            deadline = time.time() + 30
            while not release.exists() and time.time() < deadline:
                time.sleep(0.05)
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "native-t1",
                "turnId": turn_id,
                "itemId": "m-live",
                "delta": " TURN_DONE",
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-t1",
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [
                        {
                            "type": "agentMessage",
                            "id": "m-live",
                            "text": "LIVE_COMPACT_PROBE TURN_DONE",
                        }
                    ],
                },
            },
        })
    elif method == "thread/compact/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        send({"jsonrpc": "2.0", "method": "turn/started", "params": {"threadId": "native-t1", "turn": {"id": "turn-compact", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/started", "params": {"threadId": "native-t1", "item": {"type": "contextCompaction", "id": "compact-1"}}})
        send({"jsonrpc": "2.0", "method": "item/completed", "params": {"threadId": "native-t1", "item": {"type": "contextCompaction", "id": "compact-1"}}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "native-t1", "turn": {"id": "turn-compact", "status": "completed", "items": []}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def read_calls(log: Path) -> list[dict]:
    if not log.exists():
        return []
    return [json.loads(line) for line in log.read_text().splitlines() if line.strip()]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-compact-queue-"))
    home, repo, bin_dir, release_dir = (
        root / "home",
        root / "repo",
        root / "bin",
        root / "release",
    )
    for directory in (home, repo, bin_dir, release_dir):
        directory.mkdir()
    (home / "config.json").write_text('{"defaultProvider":"codex"}\n')
    log = root / "codex.log"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n'
    )
    codex.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    git_env = dict(os.environ)
    git_env["GIT_CONFIG_NOSYSTEM"] = "1"
    git_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    (root / "gitconfig").write_text("")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, env=git_env, check=True, capture_output=True)

    evidence = Path(args.evidence_dir) / f"compact-queue-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["BATON_COMPACT_QUEUE_LOG"] = str(log)
        env["BATON_PROBE_RELEASE_DIR"] = str(release_dir)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 0.5, transcript)

        for character in "hello":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "live delta is visible while the turn is gated",
                wait_for_screen(
                    master,
                    "LIVE_COMPACT_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        deadline = time.time() + args.timeout
        while time.time() < deadline and not list(release_dir.glob("live-*.ready")):
            pump(master, 0.05, transcript)
        checks.append(("fake provider is waiting on the release file", bool(list(release_dir.glob("live-*.ready")))))

        before = read_calls(log)
        checks.append(
            (
                "no compaction request before the command",
                not any(call["method"] == "thread/compact/start" for call in before),
            )
        )

        os.write(master, b"/compact\r")
        checks.append(
            (
                "compact picker opens during the turn",
                wait_for_screen(
                    master,
                    "Native Codex compaction",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 1.2, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "queue notice is shown",
                wait_for_screen(
                    master,
                    "compaction queued; it runs when this turn finishes",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("the live response is still on screen", "LIVE_COMPACT_PROBE" in screen))
        checks.append(("the turn has not completed yet", "TURN_DONE" not in screen))
        during = read_calls(log)
        checks.append(
            (
                "no compaction request while the turn runs",
                not any(call["method"] == "thread/compact/start" for call in during),
            )
        )
        (evidence / "queued.txt").write_text(screen + "\n")

        (release_dir / "release").write_text("go")
        checks.append(
            (
                "native compaction finishes after the turn",
                wait_for_screen(
                    master,
                    "native compaction finished",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "the released turn completed",
                wait_for_screen(
                    master, "TURN_DONE", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        after = read_calls(log)
        compact = [
            index
            for index, call in enumerate(after)
            if call["method"] == "thread/compact/start"
        ]
        turns = [
            index for index, call in enumerate(after) if call["method"] == "turn/start"
        ]
        checks.append(("exactly one compaction request is sent", len(compact) == 1))
        checks.append(
            (
                "the compaction request follows the turn start",
                bool(compact and turns and compact[0] > turns[0]),
            )
        )
        checks.append(
            (
                "the compaction request addresses the native thread",
                bool(
                    compact
                    and after[compact[0]]["params"].get("threadId") == "native-t1"
                ),
            )
        )
        (evidence / "calls.json").write_text(json.dumps(after, indent=2) + "\n")
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                os.write(master, b"/quit\r")
                pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(transcript)
        failed = [name for name, ok in checks if not ok]
        passed = error is None and exit_code == 0 and not failed
        if error is None and failed:
            error = "failed checks: " + ", ".join(failed)
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
