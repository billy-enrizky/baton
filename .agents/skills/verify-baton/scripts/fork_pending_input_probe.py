#!/usr/bin/env python3
"""Prove session commands typed during a pending submit stay in the composer.

The turn's apiKeyCommand blocks the engine inside execute_turn before
TurnStarted, so the real TUI sits in submit_pending while the fake Codex app
server has received no turn. While that window is held the probe sends /new
and /fork: each must show the wait notice, keep the command in the composer,
switch no thread, and create no fork row. Ctrl+N and a palette /sessions must
be refused with the same wait notice, keep the composer and thread, and leave
no draft or overlay behind. Releasing the key command lets TurnStarted clear
submit_pending; Enter on the held /fork then dispatches it (it reports the
open-turn fork refusal because the turn is now live), and a fresh /new opens a
draft immediately. Zero model calls.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shlex
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = Path(os.environ["BATON_PENDING_LOG"])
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
                "delta": "HELD_PENDING_INPUT_DELTA",
            },
        })
        (release_dir / "turn-1.ready").write_text("ready")
        wait_for(release_dir / "release-1")
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-t1",
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "m-live", "text": "HELD_PENDING_INPUT_DELTA DONE"}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

API_KEY_COMMAND = r'''#!/usr/bin/env python3
import os
import sys
import time
from pathlib import Path

directory = Path(os.environ["BATON_PENDING_KEY_DIR"])
counter = directory / "count"
count = int(counter.read_text()) if counter.exists() else 0
count += 1
counter.write_text(str(count))
(directory / f"invoked-{count}").write_text(str(os.getpid()))
if count == 1:
    # The startup warm-up resolves the key first. Fail fast so the result is
    # not cached and the turn's own resolution is the invocation that blocks.
    sys.exit(1)
deadline = time.time() + float(os.environ.get("BATON_PENDING_KEY_TIMEOUT", "4.5"))
release = directory / f"release-{count}"
while not release.exists():
    if time.time() >= deadline:
        sys.exit(2)
    time.sleep(0.02)
print("probe-api-key", flush=True)
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def composer_box_rows(text: str) -> list[str]:
    lines = text.splitlines()
    top = next((i for i, line in enumerate(lines) if line.startswith("┌")), None)
    if top is None:
        return []
    bottom = next(
        (i for i in range(top + 1, len(lines)) if lines[i].startswith("└")),
        None,
    )
    if bottom is None:
        return []
    return lines[top : bottom + 1]


def composer_draft(text: str) -> str:
    return "\n".join(composer_box_rows(text)[1:-1])


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_screen_without(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle not in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_notice(master, notice, timeout, transcript, width, height, hold=0.15):
    deadline = time.time() + timeout
    seen_at = None
    while time.time() < deadline:
        data = probe.read_available(master)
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


def wait_for_file(path: Path, timeout: float, master, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if path.is_file():
            return True
        time.sleep(0.05)
    return False


def wait_for_log_method(log: Path, method: str, timeout: float, master, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if log.exists():
            for line in log.read_text().splitlines():
                if not line.strip():
                    continue
                try:
                    frame = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if frame.get("method") == method:
                    return True
        time.sleep(0.05)
    return False


def log_methods(log: Path) -> list[str]:
    if not log.exists():
        return []
    methods = []
    for line in log.read_text().splitlines():
        if not line.strip():
            continue
        try:
            methods.append(json.loads(line).get("method") or "")
        except json.JSONDecodeError:
            continue
    return methods


def thread_rows(home: Path) -> list[tuple[str, str, str]]:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return list(conn.execute("SELECT id, title, current_provider FROM threads ORDER BY created_at"))
    finally:
        conn.close()


def turn_phase(home: Path, thread_id: str, turn: int) -> str | None:
    conn = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        row = conn.execute(
            "SELECT phase FROM turns WHERE thread_id = ? AND turn = ?", (thread_id, turn)
        ).fetchone()
        return row[0] if row else None
    finally:
        conn.close()


def seed_thread(binary: str, env: dict[str, str], cwd: Path, home: Path) -> str:
    created = subprocess.run(
        [binary, "-C", str(cwd), "new", "fork fixture"],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    if "created thread" not in created.stdout:
        raise RuntimeError(f"baton new did not create a thread: {created.stdout!r}")
    conn = sqlite3.connect(home / "baton.sqlite")
    row = conn.execute(
        "SELECT id FROM threads WHERE title = 'fork fixture' ORDER BY created_at DESC LIMIT 1"
    ).fetchone()
    if row is None:
        conn.close()
        raise RuntimeError("baton new left no thread row")
    thread_id = row[0]
    stamp = "2026-12-19T00:00:00Z"
    conn.execute(
        "UPDATE threads SET current_provider = 'codex', current_model = NULL WHERE id = ?",
        (thread_id,),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
        "VALUES (?, 1, 'user', 'codex', NULL, ?, ?)",
        (thread_id, "first prompt", stamp),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
        "VALUES (?, 1, 'assistant', 'codex', NULL, ?, ?)",
        (thread_id, "first reply", stamp),
    )
    conn.execute(
        "INSERT INTO turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at) "
        "VALUES (?, 1, 'codex', NULL, 'completed', NULL, 'provider-turn-1', ?, ?)",
        (thread_id, stamp, stamp),
    )
    conn.commit()
    conn.close()
    return thread_id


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

    root = Path(tempfile.mkdtemp(prefix="baton-pending-input-"))
    home, fake_home, repo, bin_dir, release_dir, key_dir = (
        root / "home",
        root / "fake-home",
        root / "repo",
        root / "bin",
        root / "release",
        root / "key",
    )
    for directory in (home, fake_home, repo, bin_dir, release_dir, key_dir):
        directory.mkdir()
    log = root / "codex.log"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + shlex.quote(sys.executable) + " " + shlex.quote(str(agent)) + ' "$@"\n'
    )
    codex.chmod(0o755)
    key_script = root / "api_key_command.py"
    key_script.write_text(API_KEY_COMMAND)
    key_script.chmod(0o755)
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

    base_config = {"defaultProvider": "codex", "defaultMode": "single"}
    (home / "config.json").write_text(json.dumps(base_config) + "\n")
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(fake_home),
            "BATON_HOME": str(home),
            "BATON_TEST_NO_AUTO_IMPORT": "1",
            "CLAUDE_CONFIG_DIR": str(fake_home / ".claude"),
            "CODEX_HOME": str(fake_home / ".codex"),
            "GEMINI_HOME": str(fake_home / ".gemini"),
            "CURSOR_HOME": str(fake_home / ".cursor"),
            "GROK_HOME": str(fake_home / ".grok"),
            "XDG_CONFIG_HOME": str(fake_home / ".config"),
            "TERM": "xterm-256color",
            "NO_COLOR": "1",
            "PATH": f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
            "BATON_PENDING_LOG": str(log),
            "BATON_PROBE_RELEASE_DIR": str(release_dir),
            "BATON_PROBE_RELEASE_TIMEOUT": str(max(args.timeout * 4, 60)),
            "BATON_PENDING_KEY_DIR": str(key_dir),
            "BATON_KEYCHAIN_COMMAND": str(root / "absent-keychain"),
            "BATON_KEEP_AWAKE_COMMAND": "",
        }
    )
    thread_id = seed_thread(str(binary), env, repo, home)

    pending_config = dict(base_config)
    pending_config["codex"] = {
        "mode": "api",
        "apiKeyEnv": "BATON_PROBE_PENDING_KEY",
        "apiKeyCommand": [sys.executable, str(key_script)],
    }
    (home / "config.json").write_text(json.dumps(pending_config) + "\n")

    evidence = Path(args.evidence_dir) / f"fork-pending-input-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary), "-t", thread_id], env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            raise RuntimeError("TUI did not show the composer")
        if not wait_for_log_method(log, "initialized", args.timeout, master, transcript, args.width, args.height):
            raise RuntimeError("fake Codex app server never received initialize/initialized")
        probe.pump(master, 0.5, transcript)
        checks.append(
            (
                "the startup warm-up resolved the key once before the turn",
                (key_dir / "invoked-1").is_file() and not (key_dir / "invoked-2").exists(),
            )
        )

        for character in "pending input probe":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        os.write(master, b"\r")

        if not wait_for_file(key_dir / "invoked-2", args.timeout, master, transcript, args.width, args.height):
            raise RuntimeError("the turn's apiKeyCommand never blocked")
        probe.pump(master, 0.3, transcript)
        checks.append(
            (
                "no provider turn has started while the submit is pending",
                "turn/start" not in log_methods(log),
            )
        )

        os.write(master, b"/new\r")
        new_hold = wait_for_notice(
            master,
            "wait for the turn to start before using /new; the command stays in the composer",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("a pending submit holds /new with the wait notice", new_hold is not None))
        if new_hold is not None:
            checks.append(("/new stays in the composer box", "/new" in composer_draft(new_hold)))
            checks.append(
                (
                    "the held /new opened no draft thread",
                    "New thread" not in new_hold
                    and "new thread, unsaved" not in new_hold
                    and len(thread_rows(home)) == 1,
                )
            )
        (evidence / "pending-new.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x15")
        probe.pump(master, 0.2, transcript)
        os.write(master, b"/fork\r")
        fork_hold = wait_for_notice(
            master,
            "wait for the turn to start before using /fork; the command stays in the composer",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(("a pending submit holds /fork with the wait notice", fork_hold is not None))
        if fork_hold is not None:
            checks.append(("/fork stays in the composer box", "/fork" in composer_draft(fork_hold)))
            checks.append(
                (
                    "the held /fork created no fork row and did not switch",
                    len(thread_rows(home)) == 1
                    and "forked" not in fork_hold
                    and "turn/start" not in log_methods(log),
                )
            )
        (evidence / "pending-fork.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x0e")
        chord_refusal = wait_for_notice(
            master,
            "wait for the turn to start before using /new",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            ("the new-thread chord is refused while the submit is pending", chord_refusal is not None)
        )
        if chord_refusal is not None:
            checks.append(
                (
                    "the refused chord keeps the thread, composer, and draft state",
                    len(thread_rows(home)) == 1
                    and "New thread" not in chord_refusal
                    and "/fork" in composer_draft(chord_refusal),
                )
            )
        (evidence / "pending-chord.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\x0b")
        checks.append(
            (
                "the command palette opens during a pending submit",
                wait_for_screen(master, "palette |", args.timeout, transcript, args.width, args.height),
            )
        )
        for character in "sessions":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        checks.append(
            (
                "the palette filters to the sessions command",
                wait_for_screen(
                    master, "palette | 1 matches", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        os.write(master, b"\r")
        palette_refusal = wait_for_notice(
            master,
            "wait for the turn to start before using /sessions",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "a palette session command is refused while the submit is pending",
                palette_refusal is not None,
            )
        )
        if palette_refusal is not None:
            checks.append(
                (
                    "the refused palette command closes the palette and keeps the thread and composer",
                    "palette |" not in palette_refusal
                    and len(thread_rows(home)) == 1
                    and "New thread" not in palette_refusal
                    and "/fork" in composer_draft(palette_refusal),
                )
            )
        (evidence / "pending-palette.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        # The palette Enter changed the overlay, which arms the one-second
        # view-transition guard for Enter. Let it expire so the post-admission
        # Enter below reaches the composer instead of being guarded.
        probe.pump(master, 1.2, transcript)

        (key_dir / "release-2").write_text("go")
        checks.append(
            (
                "the released turn reaches the provider after TurnStarted",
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
        checks.append(
            (
                "TurnStarted clears the hold notice",
                wait_for_screen_without(
                    master,
                    "wait for the turn to start before using",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        probe.pump(master, 0.2, transcript)

        os.write(master, b"\r")
        refused = wait_for_notice(
            master,
            "cannot fork: cannot fork while a turn is open",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "Enter on the held /fork dispatches it after admission",
                refused is not None
                and "wait for the turn to start before using" not in refused
                and len(thread_rows(home)) == 1,
            )
        )
        if refused is not None:
            checks.append(
                ("the composer is empty after the held /fork dispatches", "Ask anything" in composer_draft(refused))
            )
        (evidence / "after-admission-fork.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"/new\r")
        new_draft = wait_for_notice(
            master,
            "new thread, unsaved until you send a message",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks.append(
            (
                "/new typed after admission opens a draft immediately",
                new_draft is not None
                and "New thread" in new_draft
                and len(thread_rows(home)) == 1,
            )
        )
        (evidence / "after-admission-new.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        (release_dir / "admit-1").write_text("go")
        checks.append(
            (
                "the admitted source turn is still gated by the provider",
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
        (release_dir / "release-1").write_text("go")
        deadline = time.time() + args.timeout
        phase = None
        while time.time() < deadline:
            phase = turn_phase(home, thread_id, 2)
            if phase == "completed":
                break
            probe.pump(master, 0.1, transcript)
        checks.append(("the source turn completes in the background tab", phase == "completed"))
        probe.pump(master, 0.3, transcript)
        checks.append(
            (
                "exactly one provider turn was started",
                log_methods(log).count("turn/start") == 1,
            )
        )
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            probe.pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                os.write(master, b"/quit\r")
                probe.pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                exit_code = probe.reap(pid, 5)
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
            "binary": probe.binary_identity(binary),
            "thread_id": thread_id,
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
