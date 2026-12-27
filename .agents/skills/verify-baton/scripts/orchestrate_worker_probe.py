#!/usr/bin/env python3
"""Prove orchestrate dispatch visibility, plan-ordered worker tabs, and the /workers deep dive."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, read_available, reap, set_size, unique_suffix  # noqa: E402

DEFAULT_MODEL = "deepseek-ai/DeepSeek-V4.1-Flash-1017"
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
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": f"fake-message-{turns}",
                    "type": "agentMessage",
                    "text": "WORKER_DONE",
                },
            },
        })
        # A planner-feed probe holds the live block open long enough to
        # exercise expand, collapse, and click. Worker runs leave it unset.
        delay = os.environ.get("BATON_PROBE_PLANNER_DELAY")
        if delay:
            time.sleep(float(delay))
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
    titles = ["say ok", "say ok again", "say ok once more"] if fake_codex else ["say ok"]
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


def banner_title_needle(title: str) -> str:
    """The open notice names the thread even when a long banner has scrolled
    out of the visible transcript."""
    return f"opened {title[:40]}"


def thread_title_needle(title: str) -> str:
    """The banner title row is unique per thread and cannot be satisfied by a
    stale notice left in scrollback. A long title is truncated in the banner,
    so match a prefix that fits every supported width."""
    return f"\n   {title[:40]}"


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
        help="put a scripted codex app-server first on PATH, with three workers and no model spend",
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
        help="give the last fake worker a title that must wrap, then check its tail",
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

    evidence = Path(args.evidence_dir) / f"orchestrate-worker-probe-{unique_suffix()}"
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
        dispatch_sent = time.time()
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
            lambda text: re.search(r"running\s+\d+[sm]", text) is not None,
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
        # The dispatch transition arms the view guard for one second and a
        # click inside that window is dropped. Wait it out before measuring.
        held = 1.1 - (time.time() - dispatch_sent)
        if held > 0:
            pump(master, held, transcript)
        # Click the first worker's row in the live orchestration panel. The
        # row uses the same switch path as a tab and returns through tab 1.
        lines = read_screen().splitlines()
        row, row_line = next(
            (index, line)
            for index, line in enumerate(lines)
            if f"[1] {titles[0]}" in line
        )
        row_column = row_line.find("[1]")
        row_click_sent = time.time()
        os.write(master, sgr_mouse(0, row_column + 1, row, True))
        os.write(master, sgr_mouse(0, row_column + 1, row, False))
        row_seen = wait_for_keystroke(
            banner_title_needle(titles[0]),
            args.max_click_ms / 1000,
            "click_worker_row",
        )
        worker_row_click_ms: list[dict[str, object]] = [
            {
                "worker": 1,
                "ms": int((marks["click_worker_row"] - row_click_sent) * 1000)
                if "click_worker_row" in marks
                else None,
                "seen": row_seen,
            }
        ]
        (evidence / "screen-worker-row.txt").write_text(read_screen())
        lines = read_screen().splitlines()
        tab_row, tab_line = next(
            (index, line) for index, line in enumerate(lines) if "1:" in line
        )
        row_back_column = tab_line.find("1:")
        row_back_sent = time.time()
        os.write(master, sgr_mouse(0, row_back_column + 1, tab_row, True))
        os.write(master, sgr_mouse(0, row_back_column + 1, tab_row, False))
        row_back_seen = wait_for_keystroke(
            thread_title_needle("dispatch probe"),
            args.max_click_ms / 1000,
            "click_worker_row_orchestrator",
        )
        orchestrator_tab_seen = orchestrator_tab_seen and row_back_seen
        worker_row_click_ms.append(
            {
                "worker": 1,
                "ms": int((marks["click_worker_row_orchestrator"] - row_back_sent) * 1000)
                if "click_worker_row_orchestrator" in marks
                else None,
                "seen": row_back_seen,
            }
        )
        # Worker threads join the tab strip as they start. Click every worker
        # tab and return to the orchestrator, then cycle the same set with Tab,
        # Shift+Tab, and Alt+number. Every switch has the same budget.
        tabs_ready = wait_until(
            lambda text: any(
                all(f"{index + 1}:" in line for index in range(1, len(titles) + 1))
                for line in text.splitlines()
            ),
            min(args.timeout, 15.0),
            "tabs",
        )
        assert tabs_ready, "not every worker tab joined the tab strip"
        click_workers_ms: list[dict[str, object]] = []
        click_orchestrators_ms: list[dict[str, object]] = []
        worker_tab_seen = True
        orchestrator_tab_seen = True
        for worker_index, title in enumerate(titles, start=1):
            tab_position = worker_index + 1  # the orchestrator is tab 1
            lines = read_screen().splitlines()
            tab_row, tab_line = next(
                (index, line)
                for index, line in enumerate(lines)
                if f"{tab_position}:" in line
            )
            worker_column = tab_line.find(f"{tab_position}:")
            click_worker_sent = time.time()
            os.write(master, sgr_mouse(0, worker_column + 1, tab_row, True))
            os.write(master, sgr_mouse(0, worker_column + 1, tab_row, False))
            key = f"click_worker_{worker_index}"
            seen = wait_for_keystroke(thread_title_needle(title), args.max_click_ms / 1000, key)
            worker_tab_seen = worker_tab_seen and seen
            click_workers_ms.append(
                {
                    "worker": worker_index,
                    "ms": int((marks[key] - click_worker_sent) * 1000)
                    if key in marks
                    else None,
                    "seen": seen,
                }
            )
            (evidence / f"screen-tab-worker-{worker_index}.txt").write_text(read_screen())
            lines = read_screen().splitlines()
            tab_row, tab_line = next(
                (index, line) for index, line in enumerate(lines) if "1:" in line
            )
            orchestrator_column = tab_line.find("1:")
            click_orchestrator_sent = time.time()
            os.write(master, sgr_mouse(0, orchestrator_column + 1, tab_row, True))
            os.write(master, sgr_mouse(0, orchestrator_column + 1, tab_row, False))
            key = f"click_orchestrator_{worker_index}"
            back_seen = wait_for_keystroke(
                thread_title_needle("dispatch probe"), args.max_click_ms / 1000, key
            )
            orchestrator_tab_seen = orchestrator_tab_seen and back_seen
            click_orchestrators_ms.append(
                {
                    "worker": worker_index,
                    "ms": int((marks[key] - click_orchestrator_sent) * 1000)
                    if key in marks
                    else None,
                    "seen": back_seen,
                }
            )
        (evidence / "screen-tab-orchestrator.txt").write_text(read_screen())
        # An empty composer makes Tab cycle to the next open thread and
        # Shift+Tab walk the same ring backwards.
        tab_cycle_ms: list[dict[str, object]] = []
        tab_key_worker_seen = True
        tab_key_orchestrator_seen = True
        for worker_index, title in enumerate(titles, start=1):
            os.write(master, b"\t")
            sent = time.time()
            key = f"tab_key_worker_{worker_index}"
            seen = wait_for_keystroke(thread_title_needle(title), args.max_tab_ms / 1000, key)
            tab_key_worker_seen = tab_key_worker_seen and seen
            tab_cycle_ms.append(
                {
                    "step": f"tab-worker-{worker_index}",
                    "ms": int((marks[key] - sent) * 1000) if key in marks else None,
                    "seen": seen,
                }
            )
        (evidence / "screen-tab-key-worker.txt").write_text(read_screen())
        os.write(master, b"\t")
        sent = time.time()
        seen = wait_for_keystroke(
            thread_title_needle("dispatch probe"),
            args.max_tab_ms / 1000,
            "tab_key_orchestrator",
        )
        (evidence / "screen-tab-key-orchestrator.txt").write_text(read_screen())
        tab_key_orchestrator_seen = seen
        tab_cycle_ms.append(
            {
                "step": "tab-orchestrator",
                "ms": int((marks["tab_key_orchestrator"] - sent) * 1000)
                if "tab_key_orchestrator" in marks
                else None,
                "seen": seen,
            }
        )
        backtab_cycle_ms: list[dict[str, object]] = []
        backtab_orchestrator_seen = True
        for step, (worker_index, title) in enumerate(reversed(list(enumerate(titles, start=1))), start=1):
            os.write(master, b"\x1b[Z")
            sent = time.time()
            key = f"backtab_worker_{worker_index}"
            seen = wait_for_keystroke(thread_title_needle(title), args.max_tab_ms / 1000, key)
            backtab_orchestrator_seen = backtab_orchestrator_seen and seen
            backtab_cycle_ms.append(
                {
                    "step": f"backtab-worker-{worker_index}",
                    "ms": int((marks[key] - sent) * 1000) if key in marks else None,
                    "seen": seen,
                }
            )
        os.write(master, b"\x1b[Z")
        sent = time.time()
        seen = wait_for_keystroke(
            thread_title_needle("dispatch probe"),
            args.max_tab_ms / 1000,
            "backtab_orchestrator",
        )
        backtab_orchestrator_seen = backtab_orchestrator_seen and seen
        backtab_cycle_ms.append(
            {
                "step": "backtab-orchestrator",
                "ms": int((marks["backtab_orchestrator"] - sent) * 1000)
                if "backtab_orchestrator" in marks
                else None,
                "seen": seen,
            }
        )
        # Alt plus a tab position jumps straight to it and back.
        alt_cycle_ms: list[dict[str, object]] = []
        alt_jump_seen = True
        for worker_index, title in enumerate(titles, start=1):
            sent = time.time()
            os.write(master, f"\x1b{worker_index + 1}".encode())
            key = f"alt_worker_{worker_index}"
            seen = wait_for_keystroke(thread_title_needle(title), args.max_tab_ms / 1000, key)
            alt_jump_seen = alt_jump_seen and seen
            alt_cycle_ms.append(
                {
                    "step": f"alt-{worker_index + 1}",
                    "ms": int((marks[key] - sent) * 1000) if key in marks else None,
                    "seen": seen,
                }
            )
        sent = time.time()
        os.write(master, b"\x1b1")
        seen = wait_for_keystroke(
            thread_title_needle("dispatch probe"),
            args.max_tab_ms / 1000,
            "alt_orchestrator",
        )
        alt_jump_seen = alt_jump_seen and seen
        alt_cycle_ms.append(
            {
                "step": "alt-1",
                "ms": int((marks["alt_orchestrator"] - sent) * 1000)
                if "alt_orchestrator" in marks
                else None,
                "seen": seen,
            }
        )
        # Open the worker picker and the worker's own thread.
        for character in "/workers":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        workers_sent = time.time()
        picker = wait_for("Workers:", args.max_dispatch_ms / 1000, "picker")
        thread_row = wait_until(
            wait_for_available_worker,
            args.max_dispatch_ms / 1000,
            "thread_row",
        )
        (evidence / "screen-workers.txt").write_text(
            read_screen()
        )
        # The view-transition guard drops the same key for one second after a
        # view opens. End it with a different key before the confirming Enter,
        # then return to the first row so the selected worker math still holds.
        os.write(master, b"\x1b[B")
        pump(master, 0.01, transcript)
        os.write(master, b"\x1b[A")
        pump(master, 0.01, transcript)
        if selected_worker is not None:
            for _ in range(selected_worker - 1):
                os.write(master, b"\x1b[B")
                pump(master, 0.01, transcript)
        os.write(master, b"\r")
        deep_dive_sent = time.time()
        opened = wait_for(
            "You are a worker in an isolated", args.max_deep_dive_ms / 1000, "opened"
        )
        # The worker prompt head is only on screen while the thread is short.
        # Once the reply and the completed run card render, the transcript
        # bottom-anchors and scrolls the preamble off the top, so read the
        # shared-stash guidance right after opening the thread.
        opened_screen = read_screen()
        if opened and "git stash apply" not in opened_screen:
            wait_for("git stash apply", args.max_deep_dive_ms / 1000, "stash_guidance")
            opened_screen = read_screen()
        (evidence / "screen-worker-opened.txt").write_text(opened_screen)
        opened_text = " ".join(opened_screen.split())
        shared_stash_guidance_seen = (
            "set work aside with a WIP commit instead" in opened_text
            and "git stash apply" in opened_text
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
        # The long-title run checks wrapping and every switch surface; a
        # scripted final message can legitimately follow a persisted live
        # delta, so the normal run owns the live-replacement assertion.
        if args.fake_codex and live_seen and not args.long_worker_title:
            live_replaced = wait_until(
                lambda text: "WORKER_LIVE" not in text,
                args.max_deep_dive_ms / 1000,
                "live_replaced",
            )
        final_visible = final_seen and final_marker in read_screen()
        worker_screen = read_screen()
        (evidence / "screen-worker-thread.txt").write_text(worker_screen)
        # The worker tab pins the compact header above the transcript, so the
        # brand, harness, folder, and permissions survive scrolling.
        pinned_header_seen = ">_ baton v" in worker_screen and (
            "permissions:" in worker_screen
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        switch_groups = {
            "click": click_workers_ms + click_orchestrators_ms,
            "row_click": worker_row_click_ms,
            "tab": tab_cycle_ms,
            "backtab": backtab_cycle_ms,
            "alt": alt_cycle_ms,
        }
        switch_summary = {
            name: {
                "attempts": len(entries),
                "seen": sum(1 for entry in entries if entry.get("seen") is True),
                "max_ms": max(
                    (entry["ms"] for entry in entries if entry.get("ms") is not None),
                    default=None,
                ),
                "entries": entries,
            }
            for name, entries in switch_groups.items()
        }
        # Every worker thread must carry the run goal, not only the planner
        # prompt. The store row is the durable truth the worker tab reads.
        goal_rows = []
        try:
            connection = sqlite3.connect(
                f"file:{home / 'baton.sqlite'}?mode=ro", uri=True
            )
            goal_rows = connection.execute(
                "select title, goal, goal_paused from threads"
            ).fetchall()
            connection.close()
        except sqlite3.Error:
            goal_rows = []
        wanted = set(titles)
        worker_goal_rows = [
            {"title": title, "goal": goal, "goal_paused": bool(paused)}
            for title, goal, paused in goal_rows
            if title in wanted
        ]
        worker_goals_ok = len(worker_goal_rows) == len(wanted) and all(
            row["goal"] == "dispatch probe" and not row["goal_paused"]
            for row in worker_goal_rows
        )
        (evidence / "worker-goals.json").write_text(
            json.dumps(worker_goal_rows, indent=2) + "\n"
        )
        metrics = {
            "worker_goals_ok": worker_goals_ok,
            "orchestrating_ms": int((marks["orchestrating"] - dispatch_sent) * 1000)
            if "orchestrating" in marks
            else None,
            "coordinator_row_ms": int((marks["coordinator"] - dispatch_sent) * 1000)
            if "coordinator" in marks
            else None,
            "worker_row_ms": int((marks["worker"] - dispatch_sent) * 1000)
            if "worker" in marks
            else None,
            "all_worker_rows_ms": int((marks["workers"] - dispatch_sent) * 1000)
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
            "pinned_header_seen": pinned_header_seen,
            "shared_stash_guidance_seen": shared_stash_guidance_seen,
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
            "switches": switch_summary,
            "max_click_ms": args.max_click_ms,
            "max_tab_ms": args.max_tab_ms,
            "worker_tab_seen": worker_tab_seen,
            "orchestrator_tab_seen": orchestrator_tab_seen,
            "tab_key_worker_seen": tab_key_worker_seen,
            "tab_key_orchestrator_seen": tab_key_orchestrator_seen,
            "backtab_orchestrator_seen": backtab_orchestrator_seen,
            "alt_jump_seen": alt_jump_seen,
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
        and metrics.get("worker_goals_ok") is True
        and metrics.get("worker_elapsed_seen") is True
        and metrics.get("wrap_tail_seen") is True
        and metrics.get("pinned_header_seen") is True
        and metrics.get("shared_stash_guidance_seen") is True
        and metrics.get("picker_ms") is not None
        and metrics["picker_ms"] <= budget
        and metrics.get("thread_row_ms") is not None
        and metrics["thread_row_ms"] <= budget
        and metrics.get("opened") is True
        and metrics.get("worker_tab_seen") is True
        and metrics.get("orchestrator_tab_seen") is True
        and all(
            group["attempts"] > 0
            and group["seen"] == group["attempts"]
            and group["max_ms"] is not None
            and group["max_ms"]
            <= (
                args.max_click_ms
                if name in ("click", "row_click")
                else args.max_tab_ms
            )
            for name, group in metrics["switches"].items()
        )
        and metrics.get("tab_key_worker_seen") is True
        and metrics.get("tab_key_orchestrator_seen") is True
        and metrics.get("backtab_orchestrator_seen") is True
        and metrics.get("alt_jump_seen") is True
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
            and (args.long_worker_title or metrics.get("live_replaced") is True)
            and metrics.get("final_visible") is True
        )
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
