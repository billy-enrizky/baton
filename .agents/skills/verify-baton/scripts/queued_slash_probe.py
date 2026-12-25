#!/usr/bin/env python3
"""Prove /plan, /init, and /review wait for a live turn and then act on it.

The fake Codex app server emits a plan update and a streamed delta for turn 1,
then waits on a release file. While the turn is live the probe queues /plan and
/init, checks neither has acted, releases the turn, and checks the plan overlay
and CLAUDE.md appear. Turn 2 streams, waits on its own release file, then edits
a tracked file before completing; /review queued during the live turn must open
on the recorded turn 2 diff only after the release. Turn 3 queues /init, opens
a second thread with /new, releases the background turn (keeping the queue
deferred), accepts an idle /logout, and confirms the deferred /init never runs
when the first thread is activated again.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shlex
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
    if "logout" in sys.argv[1:]:
        log = Path(os.environ["BATON_QUEUED_SLASH_LOG"])
        with log.open("a") as handle:
            handle.write(json.dumps({"method": "cli/logout", "params": sys.argv[1:]}) + "\n")
        print("fake codex logout")
        sys.exit(0)
    print("codex 0.0.0")
    sys.exit(0)

log = Path(os.environ["BATON_QUEUED_SLASH_LOG"])
release_dir = Path(os.environ["BATON_PROBE_RELEASE_DIR"])
repo = Path(os.environ["BATON_PROBE_REPO"])
counter = release_dir / "turn-count"


def send(value):
    print(json.dumps(value), flush=True)


def record(method, params):
    with log.open("a") as handle:
        handle.write(json.dumps({"method": method, "params": params}) + "\n")


def next_turn():
    try:
        turn = int(counter.read_text().strip()) + 1
    except (OSError, ValueError):
        turn = 1
    counter.write_text(str(turn))
    return turn


def wait_for_release(turn):
    (release_dir / f"turn-{turn}.ready").write_text("ready")
    release = release_dir / f"release-{turn}"
    budget = float(os.environ.get("BATON_PROBE_RELEASE_TIMEOUT", "120"))
    deadline = time.time() + budget
    while not release.exists():
        if time.time() >= deadline:
            print(
                f"release-{turn} did not arrive within {budget:.0f}s",
                file=sys.stderr,
                flush=True,
            )
            sys.exit(3)
        time.sleep(0.05)


def complete(thread_id, turn_id, text):
    send({
        "jsonrpc": "2.0",
        "method": "turn/completed",
        "params": {
            "threadId": thread_id,
            "turn": {
                "id": turn_id,
                "status": "completed",
                "items": [{"type": "agentMessage", "id": "m-live", "text": text}],
            },
        },
    })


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
        turn = next_turn()
        turn_id = f"turn-{turn}-{os.getpid()}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        if turn == 1:
            send({
                "jsonrpc": "2.0",
                "method": "turn/plan/updated",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "plan": [{"step": "QUEUED_SLASH_PLAN_STEP", "status": "in_progress"}],
                    "explanation": "queued slash plan",
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "itemId": "m-live",
                    "delta": "LIVE_PLAN_PROBE",
                },
            })
            wait_for_release(turn)
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "itemId": "m-live",
                    "delta": " TURN_ONE_DONE",
                },
            })
            complete("native-t1", turn_id, "LIVE_PLAN_PROBE TURN_ONE_DONE")
        elif turn == 3:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "itemId": "m-live",
                    "delta": "LIVE_DEFERRED_PROBE",
                },
            })
            wait_for_release(turn)
            complete("native-t1", turn_id, "LIVE_DEFERRED_PROBE TURN_THREE_DONE")
        else:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "itemId": "m-live",
                    "delta": "LIVE_REVIEW_PROBE",
                },
            })
            wait_for_release(turn)
            with (repo / "a.txt").open("a") as handle:
                handle.write("changed by queued slash probe\n")
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-t1",
                    "turnId": turn_id,
                    "itemId": "m-live",
                    "delta": " TURN_TWO_DONE",
                },
            })
            complete("native-t1", turn_id, "LIVE_REVIEW_PROBE TURN_TWO_DONE")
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


def wait_for_screen_without(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle not in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_stable_screen(master, needles, timeout, transcript, width, height, settle=0.15):
    deadline = time.time() + timeout
    last_change = time.time()
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
            last_change = time.time()
        text = screen_text(transcript, width, height)
        if all(needle in text for needle in needles) and time.time() - last_change >= settle:
            return text
        time.sleep(0.02)
    return None


def wait_for_file(path: Path, timeout: float, master, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if path.is_file():
            return True
        time.sleep(0.05)
    return False


def wait_for_ready(release_dir: Path, turn: int, timeout: float, master, transcript, width, height) -> bool:
    ready = release_dir / f"turn-{turn}.ready"
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if ready.is_file():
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
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-queued-slash-"))
    home, repo, bin_dir, release_dir = (
        root / "home",
        root / "repo",
        root / "bin",
        root / "release",
    )
    for directory in (home, repo, bin_dir, release_dir):
        directory.mkdir()
    (home / "config.json").write_text(
        '{"defaultProvider":"codex","defaultMode":"single"}\n'
    )
    log = root / "codex.log"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec "
        + shlex.quote(sys.executable)
        + " "
        + shlex.quote(str(agent))
        + ' "$@"\n'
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

    evidence = Path(args.evidence_dir) / f"queued-slash-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["BATON_QUEUED_SLASH_LOG"] = str(log)
        env["BATON_PROBE_RELEASE_DIR"] = str(release_dir)
        env["BATON_PROBE_REPO"] = str(repo)
        env["BATON_PROBE_RELEASE_TIMEOUT"] = str(max(args.timeout * 4, 60))
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    memory_file = repo / "CLAUDE.md"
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
                "turn 1 live delta is visible while gated",
                wait_for_screen(
                    master,
                    "LIVE_PLAN_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "fake provider waits on turn 1 release",
                wait_for_ready(
                    release_dir, 1, args.timeout, master, transcript, args.width, args.height
                ),
            )
        )
        before = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the plan overlay is not open before /plan is released",
                "QUEUED_SLASH_PLAN_STEP" not in before,
            )
        )
        checks.append(("no CLAUDE.md before /init is released", not memory_file.exists()))

        os.write(master, b"/plan\r")
        plan_notice = wait_for_stable_screen(
            master,
            ("/plan queued; it runs when this turn finishes",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("queued /plan shows its notice", plan_notice is not None))
        after_plan_queue = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "queued /plan does not open the plan overlay while the turn runs",
                "QUEUED_SLASH_PLAN_STEP" not in after_plan_queue,
            )
        )

        os.write(master, b"/init\r")
        init_notice = wait_for_stable_screen(
            master,
            ("/init queued (2 waiting); it runs when this turn finishes",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("queued /init shows its notice", init_notice is not None))
        checks.append(("no CLAUDE.md while turn 1 is gated", not memory_file.exists()))
        (evidence / "turn1-queued.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        (release_dir / "release-1").write_text("go")
        plan_view = wait_for_stable_screen(
            master,
            ("plan | 0/1 done", "QUEUED_SLASH_PLAN_STEP"),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("queued /plan opens the plan overlay after turn 1", plan_view is not None))
        checks.append(
            (
                "queued /init creates CLAUDE.md after turn 1",
                wait_for_file(
                    memory_file, args.timeout, master, transcript, args.width, args.height
                )
                and "Project overview" in memory_file.read_text(),
            )
        )
        (evidence / "turn1-after.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x1b")
        checks.append(
            (
                "escape closes the plan overlay",
                wait_for_screen_without(
                    master,
                    "QUEUED_SLASH_PLAN_STEP",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.5, transcript)

        for character in "second":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "turn 2 live delta is visible while gated",
                wait_for_screen(
                    master,
                    "LIVE_REVIEW_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "fake provider waits on turn 2 release",
                wait_for_ready(
                    release_dir, 2, args.timeout, master, transcript, args.width, args.height
                ),
            )
        )
        os.write(master, b"/review\r")
        review_notice = wait_for_stable_screen(
            master,
            ("/review queued; it runs when this turn finishes",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("queued /review shows its notice", review_notice is not None))
        queued_review = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "queued /review does not open the review overlay while the turn runs",
                "Review: turn" not in queued_review,
            )
        )
        (evidence / "turn2-queued.txt").write_text(queued_review + "\n")

        (release_dir / "release-2").write_text("go")
        review_view = wait_for_stable_screen(
            master,
            ("Review: turn 2", "changed by queued slash probe"),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "queued /review opens on the diff recorded after release",
                review_view is not None,
            )
        )
        checks.append(
            (
                "the fake provider edited the tracked file",
                "changed by queued slash probe" in (repo / "a.txt").read_text(),
            )
        )
        (evidence / "turn2-after.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x1b")
        checks.append(
            (
                "escape closes the review overlay",
                wait_for_screen_without(
                    master,
                    "Review: turn 2",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)

        # Phase 3: a queue deferred on a background thread must not run after
        # an accepted logout completes.
        memory_file.unlink(missing_ok=True)
        for character in "third":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "turn 3 live delta is visible while gated",
                wait_for_screen(
                    master,
                    "LIVE_DEFERRED_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "fake provider waits on turn 3 release",
                wait_for_ready(
                    release_dir, 3, args.timeout, master, transcript, args.width, args.height
                ),
            )
        )
        os.write(master, b"/init\r")
        init_again = wait_for_stable_screen(
            master,
            ("/init queued; it runs when this turn finishes",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("a third queued /init shows its notice", init_again is not None))

        os.write(master, b"/new\r")
        checks.append(
            (
                "/new opens a draft thread while turn 3 runs",
                wait_for_screen(
                    master,
                    "new thread, unsaved until you send a message",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        (release_dir / "release-3").write_text("go")
        deferred_notice = wait_for_stable_screen(
            master,
            ("1 queued command(s) will run when you switch to that tab",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "the background settle keeps the queued /init deferred",
                deferred_notice is not None,
            )
        )
        checks.append(
            (
                "the deferred /init has not run while its tab is in the background",
                not memory_file.exists(),
            )
        )

        os.write(master, b"/logout codex\r")
        checks.append(
            (
                "an idle /logout signs out immediately",
                wait_for_screen(
                    master,
                    "codex logout finished",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        after_logout = read_calls(log)
        checks.append(
            (
                "exactly one codex logout command ran",
                sum(1 for call in after_logout if call.get("method") == "cli/logout") == 1,
            )
        )

        os.write(master, b"\x1b[Z")
        checks.append(
            (
                "shift+tab returns to the thread with the deferred queue",
                wait_for_screen(
                    master,
                    "LIVE_REVIEW_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.5, transcript)
        checks.append(
            (
                "the deferred /init does not run after logout completes",
                not memory_file.exists(),
            )
        )
        (evidence / "after-logout.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        calls = read_calls(log)
        turns = [index for index, call in enumerate(calls) if call["method"] == "turn/start"]
        checks.append(("exactly three provider turns were started", len(turns) == 3))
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
