#!/usr/bin/env python3
"""Prove /fork branches from the latest assistant reply, not an unanswered tail.

The probe seeds one completed turn followed by failed and interrupted turns
that contain only user prompts. It drives the real TUI, then the CLI, and checks
both forks stop before the unanswered tail. It uses a throwaway BATON_HOME and
never calls a model.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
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
        "SELECT id FROM threads WHERE cwd = ? ORDER BY created_at DESC LIMIT 1",
        (str(cwd),),
    ).fetchone()
    if row is None:
        conn.close()
        raise RuntimeError("baton new left no thread row")
    thread_id = row[0]
    stamp = "2026-12-19T00:00:00Z"
    conn.execute(
        "UPDATE threads SET current_provider = 'claude', current_model = 'claude-sonnet-5-5', permission_mode = 'default' WHERE id = ?",
        (thread_id,),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell', NULL, NULL, 'ls before', ?)",
        (thread_id, stamp),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell-output', NULL, NULL, 'exit 0\nbefore.txt', ?)",
        (thread_id, stamp),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'user', 'claude', NULL, ?, ?)",
        (thread_id, "first prompt", stamp),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'assistant', 'claude', NULL, ?, ?)",
        (thread_id, "first reply", stamp),
    )
    conn.execute(
        "INSERT INTO turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at) VALUES (?, 1, 'claude', NULL, 'completed', NULL, 'provider-turn-1', ?, ?)",
        (thread_id, stamp, stamp),
    )
    for turn, prompt, phase, error in [
        (2, "failed tail prompt", "failed", "fixture failure"),
        (3, "interrupted tail prompt", "interrupted", "fixture interruption"),
    ]:
        conn.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'user', 'claude', NULL, ?, ?)",
            (thread_id, turn, prompt, stamp),
        )
        conn.execute(
            "INSERT INTO turns (thread_id, turn, provider, model, phase, error, provider_turn_id, started_at, ended_at) VALUES (?, ?, 'claude', NULL, ?, ?, NULL, ?, ?)",
            (thread_id, turn, phase, error, stamp, stamp),
        )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell', NULL, NULL, 'pwd after', ?)",
        (thread_id, stamp),
    )
    conn.execute(
        "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 0, 'shell-output', NULL, NULL, 'exit 0\nafter.txt', ?)",
        (thread_id, stamp),
    )
    conn.commit()
    conn.close()
    return thread_id


def fork_rows(home: Path, title: str) -> tuple[list[tuple[int, str, str]], list[tuple[int, str]]]:
    conn = sqlite3.connect(home / "baton.sqlite")
    row = conn.execute(
        "SELECT id FROM threads WHERE title = ? ORDER BY created_at DESC LIMIT 1",
        (title,),
    ).fetchone()
    if row is None:
        conn.close()
        return [], []
    messages = list(
        conn.execute(
            "SELECT turn, role, text FROM messages WHERE thread_id = ? ORDER BY id",
            (row[0],),
        )
    )
    turns = list(
        conn.execute(
            "SELECT turn, phase FROM turns WHERE thread_id = ? ORDER BY turn",
            (row[0],),
        )
    )
    conn.close()
    return messages, turns


def run(binary: str, timeout: float, evidence: Path) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-fork-cutoff-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-fork-cutoff-cwd-"))
    subprocess.run(
        ["git", "init", "-q"],
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    thread_id = seed_thread(binary, env, cwd, home)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        child_env = env.copy()
        child_env["TERM"] = "xterm-256color"
        os.execvpe(binary, [binary, "-t", thread_id], child_env)

    transcript = bytearray()

    def screen_text() -> str:
        screen = probe.Screen(120, 40)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    try:
        probe.set_size(master, 120, 40)
        if not probe.wait_for(master, "Ask anything", 15, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 0.8, transcript)
        os.write(master, b"/fork cutoff fixture\r")
        deadline = time.time() + timeout
        while time.time() < deadline:
            probe.pump(master, 0.2, transcript)
            if "through turn 1" in screen_text():
                break
        tui_screen = screen_text()
        (evidence / "tui-screen.txt").write_text(tui_screen + "\n")
        os.write(master, b"/quit\r")
        probe.pump(master, 0.4, transcript)
        tui_exit = probe.reap(pid, 5)
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.1)
        except OSError:
            pass

    cli = subprocess.run(
        [binary, "-t", thread_id, "fork", "cli cutoff"],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=30,
    )
    (evidence / "cli.txt").write_text(cli.stdout + cli.stderr)

    imported = subprocess.run(
        [binary, "-C", str(cwd), "new", "imported fixture"],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    if "created thread" not in imported.stdout:
        raise RuntimeError(f"baton new did not create the imported fixture: {imported.stdout!r}")
    with sqlite3.connect(home / "baton.sqlite") as conn:
        row = conn.execute(
            "SELECT id FROM threads WHERE title = 'imported fixture' ORDER BY created_at DESC LIMIT 1"
        ).fetchone()
        if row is None:
            raise RuntimeError("imported fixture left no thread row")
        imported_id = row[0]
        stamp = "2026-12-19T00:00:00Z"
        conn.execute(
            "UPDATE threads SET current_provider = 'claude', current_model = 'claude-sonnet-5-5' WHERE id = ?",
            (imported_id,),
        )
        for turn, role, text in [
            (1, "user", "imported prompt"),
            (1, "assistant", "imported reply"),
            (2, "user", "imported unanswered tail"),
        ]:
            conn.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, ?, 'claude', NULL, ?, ?)",
                (imported_id, turn, role, text, stamp),
            )
    imported_fork = subprocess.run(
        [binary, "-t", imported_id, "fork", "--json", "imported fork"],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=30,
    )
    (evidence / "imported.txt").write_text(imported_fork.stdout + imported_fork.stderr)
    try:
        imported_json = json.loads(imported_fork.stdout)
    except json.JSONDecodeError:
        imported_json = {}

    with sqlite3.connect(home / "baton.sqlite") as conn:
        conn.execute(
            "UPDATE threads SET current_provider = 'opencode', current_model = NULL WHERE id = ?",
            (thread_id,),
        )
    native_tail = subprocess.run(
        [binary, "-t", thread_id, "fork", "--native", "opencode native"],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=30,
    )
    (evidence / "opencode-native.txt").write_text(native_tail.stdout + native_tail.stderr)

    with sqlite3.connect(home / "baton.sqlite") as conn:
        conn.execute(
            "UPDATE threads SET current_provider = 'codex', current_model = NULL WHERE id = ?",
            (thread_id,),
        )
        conn.execute(
            "INSERT INTO provider_sessions (thread_id, provider, native_session_id, model, rollout_path, updated_at) VALUES (?, 'codex', 'fake-codex-session', NULL, NULL, ?)",
            (thread_id, "2026-12-19T00:00:00Z"),
        )
    provider_mismatch = subprocess.run(
        [binary, "-t", thread_id, "fork", "--native", "--turn", "1", "provider mismatch"],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
        timeout=30,
    )
    (evidence / "provider-mismatch.txt").write_text(
        provider_mismatch.stdout + provider_mismatch.stderr
    )

    tui_messages, tui_turns = fork_rows(home, "cutoff fixture")
    cli_messages, cli_turns = fork_rows(home, "cli cutoff")
    imported_messages, imported_turns = fork_rows(home, "imported fork")
    expected_messages = [
        (0, "shell", "ls before"),
        (0, "shell-output", "exit 0\nbefore.txt"),
        (1, "user", "first prompt"),
        (1, "assistant", "first reply"),
    ]
    checks = {
        "tui notices cutoff": "through turn 1" in tui_screen,
        "tui exits cleanly": tui_exit == 0,
        "tui copies the answered turn": tui_messages == expected_messages,
        "tui drops failed tail": all(
            text != "failed tail prompt" for _, _, text in tui_messages
        ),
        "tui drops interrupted tail": all(
            text != "interrupted tail prompt" for _, _, text in tui_messages
        ),
        "tui keeps terminal output before the cutoff": any(
            text == "ls before" for _, _, text in tui_messages
        ),
        "tui drops terminal output after the cutoff": all(
            text != "pwd after" for _, _, text in tui_messages
        ),
        "tui copies one terminal turn": tui_turns == [(1, "completed")],
        "cli names the cutoff": "through turn 1" in cli.stdout,
        "cli exits cleanly": cli.returncode == 0,
        "cli copies the answered turn": cli_messages == expected_messages,
        "cli drops the unanswered tails": all(
            text not in {"failed tail prompt", "interrupted tail prompt"}
            for _, _, text in cli_messages
        ),
        "cli drops terminal output after the cutoff": all(
            text != "pwd after" for _, _, text in cli_messages
        ),
        "cli copies one terminal turn": cli_turns == [(1, "completed")],
        "imported CLI exits cleanly": imported_fork.returncode == 0,
        "imported CLI names the answered turn": imported_json.get("through_turn") == 1,
        "imported CLI copies the answered turn": imported_messages
        == [(1, "user", "imported prompt"), (1, "assistant", "imported reply")],
        "imported CLI drops the unanswered tail": all(
            text != "imported unanswered tail" for _, _, text in imported_messages
        ),
        "imported CLI has no copied turn rows": imported_turns == [],
        "opencode native tail is refused": native_tail.returncode != 0,
        "opencode native refusal names the tail": "native fork keeps the whole session"
        in native_tail.stderr,
        "provider mismatch is refused": provider_mismatch.returncode != 0,
        "provider mismatch names both providers": "ran on claude, but the active provider is codex"
        in provider_mismatch.stderr,
    }
    result = {
        "passed": all(checks.values()),
        "binary": probe.binary_identity(Path(binary)),
        "thread_id": thread_id,
        "checks": [{"name": name, "passed": ok} for name, ok in checks.items()],
        "tui_messages": tui_messages,
        "tui_turns": tui_turns,
        "cli_stdout": cli.stdout,
        "cli_stderr": cli.stderr,
        "imported_stdout": imported_fork.stdout,
        "imported_stderr": imported_fork.stderr,
        "imported_messages": imported_messages,
        "imported_turns": imported_turns,
        "opencode_native_stderr": native_tail.stderr,
        "provider_mismatch_stderr": provider_mismatch.stderr,
        "evidence": str(evidence),
    }
    return result


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    evidence = Path(args.evidence_dir) / f"fork-cutoff-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    result = run(str(Path(args.binary).resolve()), args.timeout, evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
