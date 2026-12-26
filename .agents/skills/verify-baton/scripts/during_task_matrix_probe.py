#!/usr/bin/env python3
"""Prove the during-task disabled command matrix through the real TUI.

A fake Codex app server holds the first turn in both in-flight phases: it
receives turn/start while the TUI is submit_pending and waits on an admit file,
then streams a live delta and waits on a release file. While submit_pending is
gated the probe sends /import and /memory. While the running turn is gated it
sends /import, /sessions, /resume, /worktree, /worktrees, /move, /task,
/memory, and /memory --settings, reusing a different-notice command between
the /task and /memory variants so each notice must be freshly rendered and
requires no overlay, import, gh call, or worktree. After the turn is released,
/sessions must open the session browser again and /memory must open the memory
picker.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shlex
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

log = Path(os.environ["BATON_DURING_TASK_LOG"])
release_dir = Path(os.environ["BATON_PROBE_RELEASE_DIR"])


def send(value):
    print(json.dumps(value), flush=True)


def record(method, params):
    with log.open("a") as handle:
        handle.write(json.dumps({"method": method, "params": params}) + "\n")


def wait_for(path):
    budget = float(os.environ.get("BATON_PROBE_RELEASE_TIMEOUT", "120"))
    deadline = time.time() + budget
    while not path.exists():
        if time.time() >= deadline:
            print(f"{path.name} did not arrive within {budget:.0f}s", file=sys.stderr, flush=True)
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
        turn_id = f"turn-1-{os.getpid()}"
        (release_dir / "turn-1.pending").write_text("pending")
        wait_for(release_dir / "admit-1")
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "native-t1",
                "turnId": turn_id,
                "itemId": "m-live",
                "delta": "LIVE_DURING_TASK_PROBE",
            },
        })
        (release_dir / "turn-1.ready").write_text("ready")
        wait_for(release_dir / "release-1")
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "native-t1",
                "turnId": turn_id,
                "itemId": "m-live",
                "delta": " DURING_TASK_TURN_DONE",
            },
        })
        complete("native-t1", turn_id, "LIVE_DURING_TASK_PROBE DURING_TASK_TURN_DONE")
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

FAKE_GH = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

log = Path(os.environ["BATON_DURING_TASK_GH_LOG"])
with log.open("a") as handle:
    handle.write(json.dumps(sys.argv[1:]) + "\n")
print("fake gh refused during-task probe", file=sys.stderr)
sys.exit(1)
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


def wait_for_notice(master, notice, timeout, transcript, width, height, hold=0.15):
    deadline = time.time() + timeout
    seen_at = None
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        text = screen_text(transcript, width, height)
        if notice in text:
            if seen_at is None:
                seen_at = time.time()
            elif time.time() - seen_at >= hold:
                return text
        else:
            seen_at = None
        time.sleep(0.02)
    return None


def git_worktrees(repo: Path, env: dict[str, str]) -> str:
    return subprocess.run(
        ["git", "worktree", "list", "--porcelain"],
        cwd=repo,
        env=env,
        check=True,
        capture_output=True,
        text=True,
    ).stdout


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

    root = Path(tempfile.mkdtemp(prefix="baton-during-task-"))
    home, fake_home, repo, bin_dir, release_dir = (
        root / "home",
        root / "fake-home",
        root / "repo",
        root / "bin",
        root / "release",
    )
    for directory in (home, fake_home, repo, bin_dir, release_dir):
        directory.mkdir()
    (home / "config.json").write_text(
        '{"defaultProvider":"codex","defaultMode":"single"}\n'
    )
    log = root / "codex.log"
    gh_log = root / "gh.log"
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
    gh = bin_dir / "gh"
    gh.write_text(FAKE_GH)
    gh.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    git_env = dict(os.environ)
    git_env["GIT_CONFIG_NOSYSTEM"] = "1"
    git_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    git_env["HOME"] = str(fake_home)
    (root / "gitconfig").write_text("")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, env=git_env, check=True, capture_output=True)
    worktrees_before = git_worktrees(repo, git_env)

    evidence = Path(args.evidence_dir) / f"during-task-matrix-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["HOME"] = str(fake_home)
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["BATON_DURING_TASK_LOG"] = str(log)
        env["BATON_DURING_TASK_GH_LOG"] = str(gh_log)
        env["BATON_PROBE_RELEASE_DIR"] = str(release_dir)
        env["BATON_PROBE_RELEASE_TIMEOUT"] = str(max(args.timeout * 4, 60))
        env["CLAUDE_CONFIG_DIR"] = str(fake_home / ".claude")
        env["CODEX_HOME"] = str(fake_home / ".codex")
        env["GEMINI_HOME"] = str(fake_home / ".gemini")
        env["CURSOR_HOME"] = str(fake_home / ".cursor")
        env["GROK_HOME"] = str(fake_home / ".grok")
        env["XDG_CONFIG_HOME"] = str(fake_home / ".config")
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

        for character in "pending probe":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "the fake provider received turn/start while the TUI is submit_pending",
                wait_for_file(
                    release_dir / "turn-1.pending",
                    args.timeout,
                    master,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)
        pending_screen = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the live delta has not arrived while submit is pending",
                "LIVE_DURING_TASK_PROBE" not in pending_screen,
            )
        )

        os.write(master, b"/import\r")
        pending_import = wait_for_notice(
            master,
            "wait for the current turn to finish before importing",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "a pending submit rejects /import with the wait notice",
                pending_import is not None,
            )
        )
        checks.append(
            (
                "the pending /import opened no overlay and called no gh",
                pending_import is not None and not gh_log.exists(),
            )
        )

        os.write(master, b"/memory\r")
        pending_memory = wait_for_notice(
            master,
            "wait for the current turn to finish before editing memory",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "a pending submit rejects /memory with the wait notice",
                pending_memory is not None,
            )
        )
        checks.append(
            (
                "the pending /memory opened no memory picker",
                pending_memory is not None and "Memory:" not in pending_memory,
            )
        )
        (evidence / "pending-disabled.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        (release_dir / "admit-1").write_text("go")
        checks.append(
            (
                "the admitted turn streams its live delta",
                wait_for_screen(
                    master,
                    "LIVE_DURING_TASK_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "the fake provider waits on the running-turn release",
                wait_for_file(
                    release_dir / "turn-1.ready",
                    args.timeout,
                    master,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )

        for command, notice, label, overlays in [
            (
                "/sessions",
                "wait for the current turn to finish before using /sessions",
                "sessions",
                ("Sessions",),
            ),
            (
                "/resume",
                "wait for the current turn to finish before using /resume",
                "resume",
                ("Sessions",),
            ),
            (
                "/worktree probe title",
                "wait for the current turn to finish before creating a worktree",
                "worktree",
                (),
            ),
            (
                "/worktrees",
                "wait for the current turn to finish before managing worktrees",
                "worktrees",
                ("worktrees |", "loading worktrees..."),
            ),
            (
                "/move /tmp",
                "wait for the current turn to finish before moving",
                "move",
                (),
            ),
            (
                "/task",
                "wait for the current turn to finish before starting a task",
                "task picker",
                ("Issues:", "Linear issues:"),
            ),
            (
                "/import extra",
                "wait for the current turn to finish before importing",
                "invalid import",
                (),
            ),
            (
                "/task 7",
                "wait for the current turn to finish before starting a task",
                "task number",
                ("Issues:", "Linear issues:"),
            ),
            (
                "/memory",
                "wait for the current turn to finish before editing memory",
                "memory",
                ("Memory:",),
            ),
            (
                "/sessions",
                "wait for the current turn to finish before using /sessions",
                "sessions before memory settings",
                ("Sessions",),
            ),
            (
                "/memory --settings",
                "wait for the current turn to finish before editing memory",
                "memory settings",
                ("Memory:",),
            ),
        ]:
            os.write(master, (command + "\r").encode())
            shown = wait_for_notice(
                master,
                notice,
                args.timeout,
                transcript,
                args.width,
                args.height,
            )
            checks.append((f"a running turn rejects {label} with the wait notice", shown is not None))
            checks.append(
                (
                    f"the running {label} command opened no overlay",
                    shown is not None and not any(title in shown for title in overlays),
                )
            )
        running_screen = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "no gh call ran during the gated running turn",
                not gh_log.exists(),
            )
        )
        checks.append(
            (
                "no worktree was created during the gated running turn",
                git_worktrees(repo, git_env) == worktrees_before,
            )
        )
        (evidence / "running-disabled.txt").write_text(running_screen + "\n")

        (release_dir / "release-1").write_text("go")
        checks.append(
            (
                "the turn completes after its release",
                wait_for_screen(
                    master,
                    "DURING_TASK_TURN_DONE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)

        os.write(master, b"/sessions\r")
        session_browser = wait_for_stable_screen(
            master,
            ("Sessions: 1",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "/sessions opens the session browser after the turn finishes",
                session_browser is not None,
            )
        )
        (evidence / "after-turn.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape closes the session browser",
                wait_for_screen_without(
                    master,
                    "Sessions:",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)

        os.write(master, b"/task bogus\r")
        checks.append(
            (
                "/task validates its argument again after the turn finishes",
                wait_for_screen(
                    master,
                    "usage: /task [issue number]",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)

        os.write(master, b"/memory\r")
        memory_picker = wait_for_stable_screen(
            master,
            ("Memory: 1/",),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "/memory opens the memory picker after the turn finishes",
                memory_picker is not None,
            )
        )
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape closes the memory picker",
                wait_for_screen_without(
                    master,
                    "Memory:",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.3, transcript)

        calls = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
        checks.append(
            (
                "exactly one provider turn was started",
                sum(1 for call in calls if call.get("method") == "turn/start") == 1,
            )
        )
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
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
