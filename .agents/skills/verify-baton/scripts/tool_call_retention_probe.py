#!/usr/bin/env python3
"""Prove T3's deleteOldToolCalls setting through the real binary.

Drives the real TUI to toggle `delete old tool calls` in /settings, checks the
policy lock, and starts a real `baton serve` against a seeded store to prove
the six-hour pass, the 1 GiB gate, the idle cutoffs, the side-chat, active-turn
and queued-task protections, and the stamp that holds the interval.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

UP = b"\x1b[A"
DOWN = b"\x1b[B"
RIGHT = b"\x1b[C"
LEFT = b"\x1b[D"

# 1 GiB of live pages: 262,144 pages of 4 KiB, the store's page size.
BALLAST_ROWS = 262_144


def iso(days_ago: float = 0) -> str:
    moment = datetime.now(timezone.utc) - timedelta(days=days_ago)
    return moment.isoformat(timespec="milliseconds").replace("+00:00", "Z")


def make_store(binary: Path, home: Path, cwd: Path) -> Path:
    env = dict(os.environ, BATON_HOME=str(home), TERM="xterm-256color")
    subprocess.run(
        [str(binary), "doctor", "--json"],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    database = home / "baton.sqlite"
    if not database.is_file():
        raise RuntimeError(f"doctor did not create {database}")
    return database


class Tui:
    def __init__(
        self,
        binary: Path,
        home: Path,
        cwd: Path,
        env_extra: dict[str, str] | None = None,
        width: int = 120,
        height: int = 40,
    ):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        env = os.environ.copy()
        env.update(BATON_HOME=str(home), TERM="xterm-256color", NO_COLOR="1")
        if env_extra:
            env.update(env_extra)
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(master, width, height)
        self.pid = pid
        self.master = master

    def text(self) -> str:
        screen = Screen(self.width, self.height)
        screen.feed(bytes(self.transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def pump(self, duration: float = 0.2) -> None:
        pump(self.master, duration, self.transcript)

    def wait(self, needle: str, timeout: float = 10.0) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(self.master, 0.1, self.transcript)
            if needle in self.text():
                return True
        return False

    def send(self, data: bytes, settle: float = 0.15) -> None:
        os.write(self.master, data)
        self.pump(settle)

    def open_settings_on(self, label: str, limit: int = 24) -> bool:
        self.send(b"/settings", 0.2)
        self.send(b"\r", 0.2)
        self.wait("Settings: global and", 5.0)
        for _ in range(limit):
            if f"❯ {label}" in self.text():
                return True
            self.send(UP, 0.08)
        return f"❯ {label}" in self.text()

    def close(self) -> None:
        try:
            os.write(self.master, b"\x1b")
            self.pump(0.2)
            os.write(self.master, b"/quit\r")
        except OSError:
            pass
        try:
            os.close(self.master)
        except OSError:
            pass
        reap(self.pid, 4)


def config_json(home: Path) -> dict:
    path = home / "config.json"
    if not path.is_file():
        return {}
    return json.loads(path.read_text() or "{}")


def settings_legs(root: Path, binary: Path, checks: list[tuple[str, bool]]) -> None:
    home = root / "tui-home"
    cwd = root / "tui-project"
    home.mkdir(parents=True)
    cwd.mkdir(parents=True)
    database = make_store(binary, home, cwd)
    tui = Tui(binary, home, cwd)
    try:
        checks.append(("tui: composer ready", tui.wait("Ask anything", 15)))
        checks.append(("tui: settings opens on the new row", tui.open_settings_on("delete old tool calls")))
        text = tui.text()
        checks.append(
            (
                "tui: row shows off and its hint",
                "delete old tool calls: off, labs; runs over 1 GiB" in text,
            )
        )
        checks.append(
            (
                "tui: row exposes every choice",
                "options: [off], on" in text,
            )
        )
        tui.send(RIGHT)
        tui.send(b"\r", 0.4)
        checks.append(
            (
                "tui: turning it on shows the notice",
                tui.wait("delete old tool calls on;", 5),
            )
        )
        checks.append(
            ("tui: turning it on writes config", config_json(home).get("deleteOldToolCalls") is True)
        )
        with sqlite3.connect(database) as db:
            rows = db.execute(
                "SELECT target, action FROM audit_events WHERE target = 'delete_old_tool_calls'"
            ).fetchall()
        checks.append(
            (
                "tui: turning it on records an audit row",
                any(action == "settings.write" for _, action in rows),
            )
        )
        tui.send(LEFT)
        tui.send(b"\r", 0.4)
        checks.append(
            ("tui: turning it off shows the notice", tui.wait("delete old tool calls off;", 5))
        )
        checks.append(
            ("tui: turning it off writes config", config_json(home).get("deleteOldToolCalls") is False)
        )
        (root / "settings-screen.txt").write_text(tui.text() + "\n")
    finally:
        tui.close()

    locked_home = root / "locked-home"
    locked_cwd = root / "locked-project"
    locked_home.mkdir(parents=True)
    locked_cwd.mkdir(parents=True)
    make_store(binary, locked_home, locked_cwd)
    policy = root / "locked-policy.json"
    policy.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "organization": "Example Corp",
                "settings": {"deleteOldToolCalls": {"value": True, "locked": True}},
                "limits": {},
            }
        )
    )
    (locked_home / "config.json").write_text(json.dumps({"deleteOldToolCalls": False}) + "\n")
    locked = Tui(binary, locked_home, locked_cwd, {"BATON_POLICY_FILE": str(policy)})
    try:
        locked.wait("Ask anything", 15)
        checks.append(("locked: settings opens on the row", locked.open_settings_on("delete old tool calls")))
        text = locked.text()
        checks.append(
            (
                "locked: row shows the locked value and organization",
                "delete old tool calls: on, locked by Example Corp" in text,
            )
        )
        locked.send(LEFT)
        locked.send(b"\r", 0.4)
        checks.append(
            (
                "locked: enter refuses and names the lock",
                "Example Corp policy locks delete old tool calls at true" in locked.text(),
            )
        )
        checks.append(
            (
                "locked: refused write leaves config untouched",
                config_json(locked_home).get("deleteOldToolCalls") is False,
            )
        )
        (root / "locked-screen.txt").write_text(locked.text() + "\n")
    finally:
        locked.close()


def seed_thread(db: sqlite3.Connection, thread_id: str, title: str, cwd: str, updated: str) -> None:
    db.execute(
        "INSERT INTO threads (id, title, cwd, current_provider, current_model, created_at, updated_at) "
        "VALUES (?, ?, ?, 'codex', NULL, ?, ?)",
        (thread_id, title, cwd, updated, updated),
    )
    rows = [
        ("user", "prompt"),
        ("assistant", "answer"),
        ("diff", "diff --git a/x b/x"),
        ("shell", "ls"),
        ("shell-output", "ok\n"),
        ("reasoning", "thought"),
        ("tool", "✓ read file"),
        ("tool", "✗ failed test"),
    ]
    for role, text in rows:
        db.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
            "VALUES (?, 1, ?, 'codex', NULL, ?, ?)",
            (thread_id, role, text, updated),
        )


def seed_retention_home(
    root: Path, name: str, binary: Path, *, ballast: bool, enabled: bool
) -> tuple[Path, Path, dict[str, str]]:
    home = root / f"{name}-home"
    cwd = root / f"{name}-project"
    home.mkdir(parents=True)
    cwd.mkdir(parents=True)
    database = make_store(binary, home, cwd)
    (home / "config.json").write_text(json.dumps({"deleteOldToolCalls": enabled}) + "\n")
    ids = {
        "old": "11111111-1111-4111-8111-111111111111",
        "fresh": "22222222-2222-4222-8222-222222222222",
        "side": "33333333-3333-4333-8333-333333333333",
        "stale": "66666666-6666-4666-8666-666666666666",
        "queued": "77777777-7777-4777-8777-777777777777",
        "delegated": "55555555-5555-4555-8555-555555555555",
        "delegatedFresh": "88888888-8888-4888-8888-888888888888",
    }
    with sqlite3.connect(database) as db:
        seed_thread(db, ids["old"], "old", str(cwd), iso(40))
        seed_thread(db, ids["fresh"], "fresh", str(cwd), iso(1 / 24))
        seed_thread(db, ids["side"], "side", str(cwd), iso(40))
        seed_thread(db, ids["stale"], "stale", str(cwd), iso(40))
        seed_thread(db, ids["queued"], "queued", str(cwd), iso(40))
        seed_thread(db, ids["delegated"], "delegated", str(cwd), iso(3))
        seed_thread(db, ids["delegatedFresh"], "delegatedFresh", str(cwd), iso(1))
        db.execute(
            "INSERT INTO side_chats (thread_id, source_thread_id, created_at) VALUES (?, ?, ?)",
            (ids["side"], ids["old"], iso(40)),
        )
        db.execute(
            "INSERT INTO turns (thread_id, turn, provider, phase, started_at) "
            "VALUES (?, 1, 'codex', 'running', ?)",
            (ids["stale"], iso(40)),
        )
        db.execute(
            "INSERT INTO orchestration_runs (id, goal, coordinator_provider, coordinator_model, plan_json, status, created_at) "
            "VALUES ('run-retention', 'goal', 'codex', 'm', '{}', 'completed', ?)",
            (iso(3),),
        )
        for key, status, age in (
            ("queued", "queued", 40),
            ("delegated", "completed", 3),
            ("delegatedFresh", "completed", 1),
        ):
            db.execute(
                "INSERT INTO orchestration_tasks (id, run_id, title, provider, model, prompt, thread_id, status, created_at) "
                "VALUES (?, 'run-retention', 'worker', 'codex', 'm', 'p', ?, ?, ?)",
                (f"task-retention-{key}", ids[key], status, iso(age)),
            )
        if ballast:
            db.execute("CREATE TABLE ballast (b BLOB)")
            db.execute(
                "INSERT INTO ballast SELECT zeroblob(4096) FROM ("
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x < ?) SELECT x FROM c)",
                (BALLAST_ROWS,),
            )
        db.commit()
    return home, cwd, ids


def roles(database: Path, thread_id: str) -> list[str]:
    with sqlite3.connect(database) as db:
        return [
            row[0]
            for row in db.execute(
                "SELECT role FROM messages WHERE thread_id = ? ORDER BY id", (thread_id,)
            )
        ]


def run_serve(
    binary: Path,
    home: Path,
    cwd: Path,
    socket_path: Path,
    stderr_path: Path,
    *,
    wait_for_stamp: bool,
    settle: float,
) -> str:
    env = dict(os.environ, BATON_HOME=str(home), TERM="xterm-256color")
    with stderr_path.open("w") as stderr:
        server = subprocess.Popen(
            [str(binary), "serve", "--socket", str(socket_path)],
            cwd=cwd,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=stderr,
        )
        try:
            deadline = time.time() + 40
            while time.time() < deadline:
                if server.poll() is not None:
                    break
                if wait_for_stamp and (home / "compacted-at-v2").is_file():
                    break
                if not wait_for_stamp and "host ready" in stderr_path.read_text():
                    break
                time.sleep(0.05)
            time.sleep(settle)
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=5)
    return stderr_path.read_text()


def serve_legs(root: Path, binary: Path, checks: list[tuple[str, bool]]) -> None:
    # 1. Over the 1 GiB gate with the setting on: the idle threads shed steps.
    home, cwd, ids = seed_retention_home(root, "over", binary, ballast=True, enabled=True)
    database = home / "baton.sqlite"
    stderr = run_serve(
        binary,
        home,
        cwd,
        root / "over.sock",
        root / "over.stderr",
        wait_for_stamp=True,
        settle=0.5,
    )
    checks.append(("serve: pass records the stamp", (home / "compacted-at-v2").is_file()))
    checks.append(
        (
            "serve: old thread keeps messages and failed steps only",
            roles(database, ids["old"])
            == ["user", "assistant", "diff", "shell", "shell-output", "tool"],
        )
    )
    checks.append(
        (
            "serve: old thread's failed tool row is the one kept",
            "✗ failed test"
            in [
                row[0]
                for row in sqlite3.connect(database).execute(
                    "SELECT text FROM messages WHERE thread_id = ? AND role = 'tool'",
                    (ids["old"],),
                )
            ],
        )
    )
    checks.append(
        (
            "serve: delegated worker thread past two days sheds steps",
            roles(database, ids["delegated"])
            == ["user", "assistant", "diff", "shell", "shell-output", "tool"],
        )
    )
    fresh_roles = roles(database, ids["fresh"])
    checks.append(
        (
            "serve: fresh thread keeps its reasoning and tool rows",
            fresh_roles.count("reasoning") == 1 and fresh_roles.count("tool") == 2,
        )
    )
    side_roles = roles(database, ids["side"])
    checks.append(
        (
            "serve: side chat keeps its rows for merge-back",
            side_roles.count("reasoning") == 1 and side_roles.count("tool") == 2,
        )
    )
    queued_roles = roles(database, ids["queued"])
    checks.append(
        (
            "serve: a queued orchestration task keeps its thread rows",
            queued_roles.count("reasoning") == 1 and queued_roles.count("tool") == 2,
        )
    )
    delegated_fresh_roles = roles(database, ids["delegatedFresh"])
    checks.append(
        (
            "serve: a delegated thread inside two days keeps its rows",
            delegated_fresh_roles.count("reasoning") == 1
            and delegated_fresh_roles.count("tool") == 2,
        )
    )
    with sqlite3.connect(database) as db:
        stale_phase = db.execute(
            "SELECT phase FROM turns WHERE thread_id = ?", (ids["stale"],)
        ).fetchone()
    stale_roles = roles(database, ids["stale"])
    checks.append(
        (
            "serve: a stale running turn is settled before retention runs",
            stale_phase == ("unverified",)
            and stale_roles.count("reasoning") == 0
            and stale_roles.count("tool") == 1,
        )
    )
    checks.append(
        (
            "serve: stderr reports the deleted count",
            "retention deleted 6 old tool call(s) and reasoning row(s)" in stderr,
        )
    )
    with sqlite3.connect(database) as db:
        freelist = db.execute("PRAGMA freelist_count").fetchone()[0]
    checks.append(("serve: deleted pages are returned", freelist == 0))

    # 2. A fresh stamp holds the six-hour interval on the next host start.
    with sqlite3.connect(database) as db:
        db.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
            "VALUES (?, 1, 'reasoning', 'codex', NULL, 'late thought', ?)",
            (ids["old"], iso(40)),
        )
        db.commit()
    stderr = run_serve(
        binary,
        home,
        cwd,
        root / "again.sock",
        root / "again.stderr",
        wait_for_stamp=False,
        settle=1.2,
    )
    checks.append(
        (
            "serve: a completed stamp holds the six-hour interval",
            roles(database, ids["old"]).count("reasoning") == 1
            and "retention deleted" not in stderr,
        )
    )

    # 3. The setting off skips the pass and writes no stamp.
    off_home, off_cwd, off_ids = seed_retention_home(
        root, "off", binary, ballast=False, enabled=False
    )
    off_stderr = run_serve(
        binary,
        off_home,
        off_cwd,
        root / "off.sock",
        root / "off.stderr",
        wait_for_stamp=False,
        settle=1.2,
    )
    checks.append(
        (
            "serve: the default setting is off",
            isinstance(config_json(off_home).get("deleteOldToolCalls"), bool)
            and config_json(off_home)["deleteOldToolCalls"] is False
            and not (off_home / "compacted-at-v2").exists()
            and "retention deleted" not in off_stderr
            and roles(off_home / "baton.sqlite", off_ids["old"]).count("reasoning") == 1,
        )
    )

    # 4. The setting on under 1 GiB records the stamp but deletes nothing.
    small_home, small_cwd, small_ids = seed_retention_home(
        root, "small", binary, ballast=False, enabled=True
    )
    small_stderr = run_serve(
        binary,
        small_home,
        small_cwd,
        root / "small.sock",
        root / "small.stderr",
        wait_for_stamp=True,
        settle=0.4,
    )
    checks.append(
        (
            "serve: the 1 GiB gate records the stamp without deleting",
            (small_home / "compacted-at-v2").is_file()
            and "retention deleted" not in small_stderr
            and roles(small_home / "baton.sqlite", small_ids["old"]).count("reasoning") == 1,
        )
    )

    # 5. A live active turn owned by another process blocks a second host before
    # retention can start, keeping the old thread rows and writing no stamp.
    live_home = root / "live-home"
    live_cwd = root / "live-project"
    live_home.mkdir(parents=True)
    live_cwd.mkdir(parents=True)
    live_database = make_store(binary, live_home, live_cwd)
    (live_home / "config.json").write_text(json.dumps({"deleteOldToolCalls": True}) + "\n")
    active = "99999999-9999-4999-8999-999999999999"
    with sqlite3.connect(live_database) as db:
        seed_thread(db, active, "active", str(live_cwd), iso(40))
        db.execute(
            "INSERT INTO turns (thread_id, turn, provider, phase, started_at, owner_pid, owner_start) "
            "VALUES (?, 1, 'codex', 'running', ?, ?, NULL)",
            (active, iso(40), os.getpid()),
        )
        db.commit()
    live_stderr = run_serve(
        binary,
        live_home,
        live_cwd,
        root / "live.sock",
        root / "live.stderr",
        wait_for_stamp=False,
        settle=0.5,
    )
    live_roles = roles(live_database, active)
    checks.append(
        (
            "serve: a live active turn blocks a second host and keeps rows with no stamp",
            f"pid {os.getpid()} has an open turn or orchestration run" in live_stderr
            and not (live_home / "compacted-at-v2").exists()
            and live_roles.count("reasoning") == 1
            and live_roles.count("tool") == 2,
        )
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-tool-call-retention-"))
    evidence = Path(args.evidence_dir) / f"tool-call-retention-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    try:
        settings_legs(root, binary, checks)
        serve_legs(root, binary, checks)
    finally:
        for pattern in ("*-screen.txt", "*.stderr"):
            for path in root.glob(pattern):
                (evidence / path.name).write_text(path.read_text())
        shutil.rmtree(root, ignore_errors=True)
    result = {
        "passed": all(ok for _, ok in checks),
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for name, ok in checks:
        print(("PASS" if ok else "FAIL"), name)
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
