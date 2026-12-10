#!/usr/bin/env python3
"""Prove orchestrate dispatch visibility and the /workers deep dive."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, read_available, reap, set_size  # noqa: E402

DEFAULT_MODEL = "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"
FAKE_PROMPT = "Reply with a short confirmation. Do not use tools."
REAL_PROMPT = "Read answer.txt in the current worktree and reply with only its contents."
REAL_ANSWER = "42"
WRAP_TAIL = "WRAP_TAIL_MARKER_DO_NOT_CUT"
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


native_id = f"fake-native-{os.getpid()}"
turns = 0
release_dir = os.environ.get("BATON_PROBE_RELEASE_DIR")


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
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": "fake-tool-1",
                    "type": "commandExecution",
                    "command": "echo DEEP_TOOL",
                    "status": "inProgress",
                },
            },
        })
        if release_dir:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": native_id,
                    "turnId": turn_id,
                    "itemId": f"fake-live-message-{turns}",
                    "delta": "WORKER_LIVE",
                },
            })
            Path(release_dir, f"live-{os.getpid()}-{turns}.ready").write_text("ready")
            release = Path(release_dir, "release")
            deadline = time.time() + 30
            while not release.exists() and time.time() < deadline:
                time.sleep(0.05)
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": "fake-tool-1",
                    "type": "commandExecution",
                    "command": "echo DEEP_TOOL",
                    "status": "completed",
                    "exitCode": 0,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": f"fake-message-{turns}",
                "delta": "WORKER_DONE",
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": "WORKER_DONE"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def plan_tasks(fake_codex: bool, long_worker_title: bool) -> list[dict[str, str]]:
    titles = ["say ok", "say ok again"] if fake_codex else ["say ok"]
    if long_worker_title:
        titles[-1] = (
            "a worker title that is deliberately long enough to overflow "
            f"a narrow transcript and end with {WRAP_TAIL}"
        )
    return [
        {
            "title": title,
            "provider": "codex",
            "model": DEFAULT_MODEL,
            "prompt": FAKE_PROMPT if fake_codex else REAL_PROMPT,
        }
        for title in titles
    ]


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument(
        "--fake-codex",
        action="store_true",
        help="put a scripted codex app-server first on PATH, with two workers and no model spend",
    )
    parser.add_argument("--max-dispatch-ms", type=int, default=1000)
    parser.add_argument("--max-deep-dive-ms", type=int, default=1000)
    parser.add_argument(
        "--max-tab-ms",
        type=int,
        default=100,
        help="budget for a Tab or Shift+Tab thread switch to show the target",
    )
    parser.add_argument(
        "--max-click-ms",
        type=int,
        default=100,
        help="budget for a tab click to show the target",
    )
    parser.add_argument(
        "--long-worker-title",
        action="store_true",
        help="give the second fake worker a title that must wrap, then check its tail",
    )
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    tasks = plan_tasks(args.fake_codex, args.long_worker_title)
    titles = [task["title"] for task in tasks]
    final_marker = "WORKER_DONE" if args.fake_codex else REAL_ANSWER

    home = Path(tempfile.mkdtemp(prefix="baton-orchestrate-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-orchestrate-repo-"))
    fake_bin = Path(tempfile.mkdtemp(prefix="baton-orchestrate-bin-")) if args.fake_codex else None
    release_dir = (
        Path(tempfile.mkdtemp(prefix="baton-orchestrate-release-"))
        if args.fake_codex
        else None
    )
    if fake_bin is not None:
        agent = fake_bin / "fake_codex.py"
        agent.write_text(FAKE_CODEX)
        agent.chmod(0o755)
        calls = fake_bin / "calls.log"
        errors = fake_bin / "errors.log"
        codex = fake_bin / "codex"
        codex.write_text(
            "#!/bin/sh\n"
            f"printf '%s\\n' \"$*\" >> {shlex.quote(str(calls))}\n"
            f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\" 2>> {shlex.quote(str(errors))}\n"
        )
        codex.chmod(0o755)
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    (repo / "README.md").write_text("dispatch probe\n")
    (repo / "answer.txt").write_text(REAL_ANSWER + "\n")
    git(repo, "add", "README.md", "answer.txt")
    git(repo, "commit", "-qm", "init")
    plan = home / "plan.json"
    plan.write_text(json.dumps({"tasks": tasks}))

    evidence = Path(args.evidence_dir) / f"orchestrate-worker-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        if fake_bin is not None:
            env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
        if release_dir is not None:
            env["BATON_PROBE_RELEASE_DIR"] = str(release_dir)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def wait_until(predicate, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if predicate(read_screen()):
                marks[key] = time.time()
                return True
        return False

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        return wait_until(lambda text: needle in text, timeout, key)

    def wait_for_keystroke(needle: str, timeout: float, key: str) -> bool:
        """Reads the PTY immediately and polls at 2 ms so a key-to-screen
        measurement is not rounded up by the slower state wait interval."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                marks[key] = time.time()
                return True
            time.sleep(0.002)
        return False

    selected_worker: int | None = None

    def wait_for_available_worker(text: str) -> bool:
        nonlocal selected_worker
        for line in text.splitlines():
            match = re.search(r"(\d+)\s+\[[^\]]+\].*thread [0-9a-f]{8}", line)
            if match:
                selected_worker = int(match.group(1))
                return True
        return False

    def sgr_mouse(button: int, column: int, row: int, pressed: bool) -> bytes:
        final = "M" if pressed else "m"
        return f"\x1b[<{button};{column + 1};{row + 1}{final}".encode()

    def tool_in_worker_transcript(text: str) -> bool:
        lines = text.splitlines()
        tool = next((index for index, line in enumerate(lines) if "DEEP_TOOL" in line), None)
        orchestration = next(
            (
                index
                for index, line in enumerate(lines)
                if "Orchestrating" in line or "coordinator |" in line
            ),
            len(lines),
        )
        return tool is not None and tool < orchestration

    worker_tab_seen = False
    orchestrator_tab_seen = False
    tab_key_worker_seen = False
    backtab_orchestrator_seen = False
    marks: dict[str, float] = {}
    metrics: dict[str, object] = {}
    try:
        assert wait_for("Ask anything", 20, "composer"), "composer missing"
        command = f"/orchestrate --plan-file {plan} dispatch probe"
        for character in command:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        sent = time.time()
        if not wait_for("Orchestrating", 1.0, "orchestrating"):
            os.write(master, b"\r")
            wait_for("Orchestrating", 2.0, "orchestrating")
        coordinator_seen = wait_for("coordinator |", args.max_dispatch_ms / 1000, "coordinator")
        first_worker_seen = wait_for(f"[1] {titles[0]}", args.max_dispatch_ms / 1000, "worker")
        def worker_rows_visible(text: str) -> bool:
            return all(
                f"[{index}] {title}" in text
                or (
                    args.long_worker_title
                    and index == len(titles)
                    and f"[{index}]" in text
                    and WRAP_TAIL in text
                )
                for index, title in enumerate(titles, start=1)
            )

        all_workers_seen = wait_until(
            worker_rows_visible,
            args.max_dispatch_ms / 1000,
            "workers",
        )
        worker_elapsed_seen = wait_until(
            lambda text: re.search(r"running \| \d+[sm]", text) is not None,
            args.max_dispatch_ms / 1000,
            "worker_elapsed",
        )
        wrap_tail_seen = True
        if args.long_worker_title:
            wrap_tail_seen = wait_for(
                WRAP_TAIL, args.max_dispatch_ms / 1000, "wrap_tail"
            )
        (evidence / "screen-dispatched.txt").write_text(
            read_screen()
        )
        # Worker threads join the tab strip as they start. Click the second
        # tab (worker 1), then click the orchestrator tab to return.
        tabs_ready = wait_until(
            lambda text: any("2:" in line for line in text.splitlines()),
            args.max_dispatch_ms / 1000,
            "tabs",
        )
        assert tabs_ready, "the worker tab never joined the tab strip"
        lines = read_screen().splitlines()
        tab_row, tab_line = next(
            (index, line) for index, line in enumerate(lines) if "2:" in line
        )
        worker_column = tab_line.find("2:")
        click_worker_sent = time.time()
        os.write(master, sgr_mouse(0, worker_column + 1, tab_row, True))
        os.write(master, sgr_mouse(0, worker_column + 1, tab_row, False))
        worker_tab_seen = wait_for_keystroke(
            "You are a worker in an isolated git worktree.",
            args.max_click_ms / 1000,
            "click_worker",
        )
        (evidence / "screen-tab-worker.txt").write_text(read_screen())
        lines = read_screen().splitlines()
        tab_row, tab_line = next(
            (index, line) for index, line in enumerate(lines) if "1:" in line
        )
        orchestrator_column = tab_line.find("1:")
        click_orchestrator_sent = time.time()
        os.write(master, sgr_mouse(0, orchestrator_column + 1, tab_row, True))
        os.write(master, sgr_mouse(0, orchestrator_column + 1, tab_row, False))
        orchestrator_tab_seen = wait_for_keystroke(
            "coordinator |", args.max_click_ms / 1000, "click_orchestrator"
        )
        (evidence / "screen-tab-orchestrator.txt").write_text(read_screen())
        # An empty composer makes Tab cycle to the next open thread and
        # Shift+Tab return. This is the one-key path through an orchestrator
        # and its workers.
        os.write(master, b"\t")
        tab_worker_sent = time.time()
        tab_key_worker_seen = wait_for_keystroke(
            "You are a worker in an isolated git worktree.",
            args.max_tab_ms / 1000,
            "tab_key_worker",
        )
        (evidence / "screen-tab-key-worker.txt").write_text(read_screen())
        os.write(master, b"\x1b[Z")
        tab_back_sent = time.time()
        backtab_orchestrator_seen = wait_for_keystroke(
            "coordinator |",
            args.max_tab_ms / 1000,
            "backtab_orchestrator",
        )
        (evidence / "screen-tab-key-orchestrator.txt").write_text(read_screen())
        # Open the worker picker and the worker's own thread.
        for character in "/workers":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        workers_sent = time.time()
        picker = wait_for("workers (", args.max_dispatch_ms / 1000, "picker")
        thread_row = wait_until(
            wait_for_available_worker,
            args.max_dispatch_ms / 1000,
            "thread_row",
        )
        (evidence / "screen-workers.txt").write_text(
            read_screen()
        )
        if selected_worker is not None:
            for _ in range(selected_worker - 1):
                os.write(master, b"\x1b[B")
                pump(master, 0.01, transcript)
        os.write(master, b"\r")
        deep_dive_sent = time.time()
        opened = wait_for(
            "You are a worker in an isolated", args.max_deep_dive_ms / 1000, "opened"
        )
        live_seen = True
        live_before_final = True
        if args.fake_codex:
            tool_seen = wait_until(
                tool_in_worker_transcript,
                args.max_deep_dive_ms / 1000,
                "worker_tool",
            )
            live_seen = wait_for(
                "WORKER_LIVE", args.max_deep_dive_ms / 1000, "worker_live"
            )
            live_before_final = live_seen and final_marker not in read_screen()
            if release_dir is not None:
                (release_dir / "release").write_text("release")
        final_seen = wait_for(final_marker, args.timeout, "worker_reply")
        live_replaced = True
        if args.fake_codex and live_seen:
            live_replaced = wait_until(
                lambda text: "WORKER_LIVE" not in text,
                args.max_deep_dive_ms / 1000,
                "live_replaced",
            )
        final_visible = final_seen and final_marker in read_screen()
        (evidence / "screen-worker-thread.txt").write_text(read_screen())
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        metrics = {
            "orchestrating_ms": int((marks["orchestrating"] - sent) * 1000)
            if "orchestrating" in marks
            else None,
            "coordinator_row_ms": int((marks["coordinator"] - sent) * 1000)
            if "coordinator" in marks
            else None,
            "worker_row_ms": int((marks["worker"] - sent) * 1000)
            if "worker" in marks
            else None,
            "all_worker_rows_ms": int((marks["workers"] - sent) * 1000)
            if "workers" in marks
            else None,
            "picker_ms": int((marks["picker"] - workers_sent) * 1000)
            if "picker" in marks
            else None,
            "thread_row_ms": int((marks["thread_row"] - workers_sent) * 1000)
            if "thread_row" in marks
            else None,
            "thread_row_after_picker_ms": int(
                (marks["thread_row"] - marks["picker"]) * 1000
            )
            if "thread_row" in marks and "picker" in marks
            else None,
            "opened": opened,
            "open_requested_ms": int((marks["opened"] - deep_dive_sent) * 1000)
            if "opened" in marks
            else None,
            "coordinator_seen": coordinator_seen,
            "first_worker_seen": first_worker_seen,
            "all_workers_seen": all_workers_seen,
            "worker_elapsed_seen": worker_elapsed_seen,
            "wrap_tail_seen": wrap_tail_seen,
            "picker": picker,
            "thread_row": thread_row,
            "worker_opened": selected_worker,
            "deep_dive_live_ms": int((marks["worker_live"] - deep_dive_sent) * 1000)
            if "worker_live" in marks
            else None,
            "deep_dive_tool_ms": int((marks["worker_tool"] - deep_dive_sent) * 1000)
            if "worker_tool" in marks
            else None,
            "tool_seen": tool_seen if args.fake_codex else None,
            "click_worker_ms": int((marks["click_worker"] - click_worker_sent) * 1000)
            if "click_worker" in marks
            else None,
            "click_orchestrator_ms": int(
                (marks["click_orchestrator"] - click_orchestrator_sent) * 1000
            )
            if "click_orchestrator" in marks
            else None,
            "max_click_ms": args.max_click_ms,
            "tab_key_worker_ms": int((marks["tab_key_worker"] - tab_worker_sent) * 1000)
            if "tab_key_worker" in marks
            else None,
            "backtab_orchestrator_ms": int(
                (marks["backtab_orchestrator"] - tab_back_sent) * 1000
            )
            if "backtab_orchestrator" in marks
            else None,
            "max_tab_ms": args.max_tab_ms,
            "worker_tab_seen": worker_tab_seen,
            "orchestrator_tab_seen": orchestrator_tab_seen,
            "tab_key_worker_seen": tab_key_worker_seen,
            "backtab_orchestrator_seen": backtab_orchestrator_seen,
            "live_seen": live_seen,
            "live_before_final": live_before_final,
            "final_seen": final_seen,
            "final_visible": final_visible,
            "live_replaced": live_replaced,
            "max_dispatch_ms": args.max_dispatch_ms,
            "max_deep_dive_ms": args.max_deep_dive_ms,
        }
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(repo, ignore_errors=True)
        if fake_bin is not None:
            calls = fake_bin / "calls.log"
            if calls.exists():
                shutil.copyfile(calls, evidence / "codex-calls.log")
            errors = fake_bin / "errors.log"
            if errors.exists():
                shutil.copyfile(errors, evidence / "codex-errors.log")
            shutil.rmtree(fake_bin, ignore_errors=True)
        if release_dir is not None:
            (release_dir / "release").write_text("release")
            shutil.rmtree(release_dir, ignore_errors=True)

    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (Path(args.evidence_dir) / "orchestrate-worker-probe-latest.path").write_text(
        str(evidence)
    )
    print(json.dumps(metrics))
    budget = args.max_dispatch_ms
    ok = (
        metrics.get("orchestrating_ms") is not None
        and metrics["orchestrating_ms"] <= budget
        and metrics.get("coordinator_row_ms") is not None
        and metrics["coordinator_row_ms"] <= budget
        and metrics.get("worker_row_ms") is not None
        and metrics["worker_row_ms"] <= budget
        and metrics.get("all_worker_rows_ms") is not None
        and metrics["all_worker_rows_ms"] <= budget
        and metrics.get("worker_elapsed_seen") is True
        and metrics.get("wrap_tail_seen") is True
        and metrics.get("picker_ms") is not None
        and metrics["picker_ms"] <= budget
        and metrics.get("thread_row_ms") is not None
        and metrics["thread_row_ms"] <= budget
        and metrics.get("opened") is True
        and metrics.get("worker_tab_seen") is True
        and metrics.get("orchestrator_tab_seen") is True
        and metrics.get("click_worker_ms") is not None
        and metrics["click_worker_ms"] <= args.max_click_ms
        and metrics.get("click_orchestrator_ms") is not None
        and metrics["click_orchestrator_ms"] <= args.max_click_ms
        and metrics.get("tab_key_worker_ms") is not None
        and metrics["tab_key_worker_ms"] <= args.max_tab_ms
        and metrics.get("backtab_orchestrator_ms") is not None
        and metrics["backtab_orchestrator_ms"] <= args.max_tab_ms
        and metrics.get("tab_key_worker_seen") is True
        and metrics.get("backtab_orchestrator_seen") is True
        and metrics.get("final_seen") is True
    )
    if args.fake_codex:
        ok = (
            ok
            and metrics.get("deep_dive_live_ms") is not None
            and metrics["deep_dive_live_ms"] <= args.max_deep_dive_ms
            and metrics.get("deep_dive_tool_ms") is not None
            and metrics["deep_dive_tool_ms"] <= args.max_deep_dive_ms
            and metrics.get("tool_seen") is True
            and metrics.get("live_before_final") is True
            and metrics.get("live_replaced") is True
            and metrics.get("final_visible") is True
        )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
