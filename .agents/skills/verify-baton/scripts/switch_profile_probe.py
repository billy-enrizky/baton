#!/usr/bin/env python3
"""Prove the `/switch` flow: harness -> profile -> model -> effort.

The fake `codex` on PATH answers `model/list` with a different model catalog
and different per-model reasoning efforts depending on the native profile
flags in its argv, and records every spawn and turn payload. The real TUI must:

1. open the harness list from `/switch`, then the profile list for Codex;
2. preselect the active profile and refuse a cooling profile in place;
3. list the models of the selected profile (not the thread's current one or
   the default profile) and offer only the efforts the selected model reports;
4. commit provider, profile pin, model, and effort together, and send the
   chosen profile flags, model, and effort on the next turn;
5. switch away from the pinned profile inside `/switch`, show the default
   profile's catalog and efforts, then cancel without changing the thread;
6. leave the thread unchanged through Left/Esc back-out, and never leak a
   cancelled flow into `/model`.

Zero network, zero provider tokens.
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

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_CODEX = '''#!{python}
import json
import os
import sys

log = os.environ.get("BATON_SWITCH_PROBE_LOG")


def record(entry):
    if not log:
        return
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry) + "\\n")
        handle.flush()


argv = sys.argv[1:]
joined = " ".join(argv)
if 'model="gpt-work"' in joined:
    profile = "work"
elif 'model="gpt-cool"' in joined:
    profile = "cool"
else:
    profile = "default"
record({{"event": "spawn", "argv": argv, "profile": profile}})

if "app-server" not in argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


native_id = "fake-switch-codex"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{}}}})
    elif method == "thread/start":
        record({{"event": "thread/start", "params": frame.get("params"), "profile": profile}})
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"thread": {{"id": native_id, "path": None}}}}}})
    elif method == "thread/resume":
        record({{"event": "thread/resume", "params": frame.get("params"), "profile": profile}})
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{}}}})
    elif method == "model/list":
        record({{"event": "model/list", "profile": profile}})
        if profile == "work":
            data = [
                {{
                    "id": "gpt-work",
                    "model": "gpt-work",
                    "hidden": False,
                    "supportedReasoningEfforts": [
                        {{"reasoningEffort": "low"}},
                        {{"reasoningEffort": "high"}},
                        {{"reasoningEffort": "ultra"}},
                        {{"reasoningEffort": "persistent"}},
                    ],
                }},
                {{"id": "gpt-work-fast", "model": "gpt-work-fast", "hidden": False}},
            ]
        else:
            data = [
                {{
                    "id": "gpt-base",
                    "model": "gpt-base",
                    "hidden": False,
                    "supportedReasoningEfforts": [{{"reasoningEffort": "medium"}}],
                }}
            ]
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"data": data, "nextCursor": None}}}})
    elif method == "turn/start":
        record({{"event": "turn/start", "params": frame.get("params"), "profile": profile}})
        turn_id = "fake-switch-turn"
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"turn": {{"id": turn_id, "status": "inProgress"}}}}}})
        send({{
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {{"threadId": native_id, "turnId": turn_id, "itemId": "fake-switch-message", "delta": json.dumps({{"reply": "SWITCH_OK"}})}},
        }})
        send({{
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {{"threadId": native_id, "turn": {{"id": turn_id, "status": "completed", "items": [{{"type": "agentMessage", "id": "fake-switch-message", "text": json.dumps({{"reply": "SWITCH_OK"}})}}]}}}},
        }})
    elif request_id is not None:
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{}}}})
'''


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def read_log(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    entries = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entries.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return entries


def fnv1a64(args: list[str]) -> str:
    value = 0xCBF29CE484222325
    for arg in args:
        encoded = arg.encode("utf-8")
        for byte in len(encoded).to_bytes(8, "big") + encoded:
            value ^= byte
            value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def read_thread(home: Path) -> tuple[dict, str | None]:
    connection = sqlite3.connect(home / "baton.sqlite")
    try:
        row = connection.execute(
            "SELECT id, current_provider, current_model, reasoning_effort, model_explicit"
            " FROM threads ORDER BY updated_at DESC LIMIT 1"
        ).fetchone()
        if row is None:
            return {}, None
        pin = connection.execute(
            "SELECT profile FROM thread_profiles WHERE thread_id = ? AND provider = 'codex'",
            (row[0],),
        ).fetchone()
        return {
            "id": row[0],
            "provider": row[1],
            "model": row[2],
            "effort": row[3],
            "model_explicit": row[4],
        }, (pin[0] if pin else None)
    finally:
        connection.close()


class TuiSession:
    def __init__(
        self,
        binary: Path,
        home: Path,
        workdir: Path,
        env: dict[str, str],
        width: int,
        height: int,
    ):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        self.pid, self.master = pty.fork()
        if self.pid == 0:
            os.chdir(workdir)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(self.master, width, height)

    def wait(self, needle: str, timeout: float) -> bool:
        return wait_for_screen(
            self.master, needle, timeout, self.width, self.height, self.transcript
        )

    def wait_gone(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle not in self.screen_text():
                return True
            time.sleep(0.05)
        return False

    def type(self, text: bytes, seconds: float = 0.4) -> None:
        os.write(self.master, text)
        pump(self.master, seconds, self.transcript)

    def screen_text(self) -> str:
        screen = Screen(self.width, self.height)
        screen.feed(bytes(self.transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def quit(self) -> int:
        self.type(b"/quit\r", 0.5)
        return reap(self.pid, 5)

    def abort(self) -> None:
        try:
            os.write(self.master, b"\x03\x03")
            pump(self.master, 0.4, self.transcript)
        except OSError:
            pass
        try:
            os.kill(self.pid, 15)
        except OSError:
            pass
        reap(self.pid, 3)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-switch-profile-"))
    home = root / "home"
    codex_home = root / "codex-home"
    workdir = root / "work"
    tools = root / "tools"
    no_hooks = root / "no-hooks"
    log = root / "spawn-log.jsonl"
    evidence = Path(args.evidence_dir) / f"switch-profile-{int(time.time())}-{os.getpid()}"
    for directory in (home, codex_home, workdir, tools, no_hooks, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    fake = tools / "codex"
    fake.write_text(FAKE_CODEX.format(python=sys.executable))
    fake.chmod(0o755)
    (codex_home / "config.toml").write_text('model = "gpt-base"\n')
    (codex_home / "work.config.toml").write_text(
        'model_provider = "workgw"\nmodel = "gpt-work"\n'
    )
    (codex_home / "cool.config.toml").write_text(
        'model_provider = "coolgw"\nmodel = "gpt-cool"\n'
    )
    config = {
        "defaultProvider": "claude",
        "defaultMode": "single",
        "activeProfiles": {"codex": "work"},
        "profiles": {
            "codex": {
                "cool": {"mode": "subscription", "codexProfile": "cool"},
                "work": {"mode": "subscription", "codexProfile": "work"},
            }
        },
        "defaultModels": {"codex": "gpt-base", "codex/work": "gpt-work"},
    }
    (home / "config.json").write_text(json.dumps(config, indent=2) + "\n")

    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True, capture_output=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"],
        cwd=workdir,
        check=True,
        capture_output=True,
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=workdir, check=True, capture_output=True)
    subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=workdir, check=True, capture_output=True)
    subprocess.run(
        ["git", "config", "core.hooksPath", str(no_hooks)],
        cwd=workdir,
        check=True,
        capture_output=True,
    )
    (workdir / "README.md").write_text("# switch probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=workdir, check=True, capture_output=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=workdir, check=True, capture_output=True)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["CODEX_HOME"] = str(codex_home)
    env["CLAUDE_CONFIG_DIR"] = str(root / "claude-config")
    env["XDG_CONFIG_HOME"] = str(root / "xdg-config")
    env["XDG_DATA_HOME"] = str(root / "xdg-data")
    env["CURSOR_HOME"] = str(root / "cursor-config")
    env["GROK_HOME"] = str(root / "grok-config")
    env["GEMINI_HOME"] = str(root / "gemini-config")
    env["BATON_SWITCH_PROBE_LOG"] = str(log)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["PATH"] = f"{tools}:{env.get('PATH', '/usr/bin:/bin')}"

    checks: dict[str, bool] = {}
    errors: list[str] = []
    session: TuiSession | None = None
    completed_transcript = bytearray()

    def check(name: str, passed: bool, detail: str = "") -> None:
        checks[name] = passed
        if not passed:
            errors.append(f"{name}: {detail}" if detail else name)

    try:
        # Create the store schema, then seed a cooling profile for Codex.
        subprocess.run(
            [str(binary), "threads", "-C", str(workdir)],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        until = (datetime.now(timezone.utc) + timedelta(hours=2)).isoformat().replace(
            "+00:00", "Z"
        )
        cool_digest = fnv1a64(['model="gpt-cool"', 'model_provider="coolgw"'])
        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute(
            "INSERT INTO profile_cooldowns (provider, profile, until, updated_at, codex_profile_digest)"
            " VALUES ('codex', 'cool', ?, ?, ?)",
            (
                until,
                datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
                cool_digest,
            ),
        )
        connection.commit()
        connection.close()

        session = TuiSession(binary, home, workdir, env, args.width, args.height)
        if not session.wait("Ask anything", args.timeout):
            raise RuntimeError("TUI did not show the composer")
        pump(session.master, 1.0, session.transcript)

        # 1. `/switch` -> harness picker -> Codex profile picker.
        session.type(b"/switch\r", 0.5)
        check("harness picker", session.wait("Switch harness", args.timeout))
        check(
            "harness picker lists codex",
            "codex" in session.screen_text(),
            session.screen_text()[-400:],
        )
        session.type(b"\x1b[B\r", 0.5)
        check("profile step for codex", session.wait("Switch profile: codex", args.timeout))
        screen = session.screen_text()
        check(
            "active profile preselected",
            "❯ ● work" in screen,
            screen[-600:],
        )
        check(
            "cooling row labeled",
            "cool" in screen and "cooling" in screen,
            screen[-600:],
        )
        (evidence / "profile-step-screen.txt").write_text(screen + "\n")

        # 2. Choosing the cooling profile is refused in place.
        session.type(b"\x1b[A\r", 0.5)
        check(
            "cooling profile refused",
            session.wait("codex profile cool is cooling", args.timeout),
            session.screen_text()[-600:],
        )
        screen = session.screen_text()
        check(
            "cooling refusal stays in the picker",
            "Switch profile: codex" in screen,
            screen[-600:],
        )

        # 3. Choose work -> its own live catalog and default model.
        session.type(b"\x1b[B\r", 0.5)
        check(
            "model step names the chosen profile",
            session.wait("Model: codex, profile work", args.timeout),
            session.screen_text()[-600:],
        )
        check(
            "work profile live model shown",
            session.wait("gpt-work-fast", args.timeout),
            session.screen_text()[-900:],
        )
        screen = session.screen_text()
        check(
            "work default model selected",
            "❯ ● gpt-work" in screen,
            screen[-900:],
        )
        check(
            "default profile live model not listed",
            "gpt-base" not in screen,
            screen[-900:],
        )
        (evidence / "work-model-step-screen.txt").write_text(screen + "\n")

        entries = read_log(log)
        work_list_spawns = [
            entry
            for entry in entries
            if entry.get("event") == "spawn"
            and 'model="gpt-work"' in " ".join(entry.get("argv", []))
        ]
        check(
            "catalog request used the work profile flags",
            bool(work_list_spawns),
            json.dumps(entries[:6]),
        )
        work_lists = [
            entry
            for entry in entries
            if entry.get("event") == "model/list" and entry.get("profile") == "work"
        ]
        check("model/list went to the work profile", bool(work_lists), json.dumps(entries[:8]))

        # 4. The effort step shows only the levels gpt-work reported.
        session.type(b"\x1b[B\x1b[A\r", 0.5)
        check(
            "effort step names the model",
            session.wait("Effort: codex/gpt-work", args.timeout),
            session.screen_text()[-600:],
        )
        screen = session.screen_text()
        for row in [
            "default (harness/model default)",
            "low",
            "high",
            "ultra",
            "persistent (long-running)",
        ]:
            check(f"effort row {row}", row in screen, screen[-900:])
        check(
            "efforts from another model are not offered",
            "medium" not in screen and "xhigh" not in screen,
            screen[-900:],
        )
        (evidence / "effort-step-screen.txt").write_text(screen + "\n")

        # 5. Commit with `high`; the tuple lands together.
        session.type(b"\x1b[B\x1b[B\r", 0.8)
        check(
            "switch notice names profile and effort",
            session.wait(
                "single harness: codex/gpt-work (work, effort high)", args.timeout
            ),
            session.screen_text()[-600:],
        )
        (evidence / "switched-screen.txt").write_text(session.screen_text() + "\n")

        thread, pin = read_thread(home)
        check(
            "thread commit is atomic",
            thread.get("provider") == "codex"
            and thread.get("model") == "gpt-work"
            and thread.get("effort") == "high"
            and thread.get("model_explicit") == 1
            and pin == "work",
            f"{thread} pin={pin}",
        )

        # 6. The next turn carries the profile flags, model, and effort.
        session.type(b"hello\r", 0.5)
        check("turn reply", session.wait("SWITCH_OK", args.timeout), session.screen_text()[-600:])
        entries = read_log(log)
        turns = [entry for entry in entries if entry.get("event") == "turn/start"]
        check(
            "turn payload carries model and effort",
            bool(turns)
            and turns[-1]["params"].get("model") == "gpt-work"
            and turns[-1]["params"].get("effort") == "high",
            json.dumps(turns[-1:]),
        )
        turn_spawns = [
            entry
            for entry in entries
            if entry.get("event") == "spawn"
            and 'model_provider="workgw"' in " ".join(entry.get("argv", []))
            and 'model="gpt-work"' in " ".join(entry.get("argv", []))
        ]
        check("turn spawn carries the work profile flags", bool(turn_spawns), json.dumps(entries[:8]))
        (evidence / "spawn-log.jsonl").write_text(log.read_text() if log.is_file() else "")

        # 7. Switching to the default profile inside `/switch` shows the
        #    default profile's catalog, then Esc cancels without changes.
        session.type(b"/switch codex\r", 0.5)
        check("profile step from pinned thread", session.wait("Switch profile: codex", args.timeout))
        check(
            "pinned profile preselected",
            "❯ ● work" in session.screen_text(),
            session.screen_text()[-600:],
        )
        session.type(b"\x1b[A\x1b[A\r", 0.5)
        check(
            "default profile model step",
            session.wait("Model: codex, default profile", args.timeout),
            session.screen_text()[-600:],
        )
        check(
            "default profile live model shown",
            session.wait("gpt-base", args.timeout),
            session.screen_text()[-900:],
        )
        screen = session.screen_text()
        check(
            "work profile live model not listed",
            "gpt-work-fast" not in screen,
            screen[-900:],
        )
        (evidence / "default-model-step-screen.txt").write_text(screen + "\n")

        session.type(b"\x1b[B\x1b[A\r", 0.5)
        check(
            "default profile effort step",
            session.wait("Effort: codex/gpt-base", args.timeout),
            session.screen_text()[-600:],
        )
        screen = session.screen_text()
        check("default model effort row", "medium" in screen, screen[-900:])
        check(
            "default model has no work-only efforts",
            "ultra" not in screen and "xhigh" not in screen,
            screen[-900:],
        )
        session.type(b"\x1b", 0.5)
        check(
            "effort escape closes the flow",
            session.wait_gone("Effort: codex/gpt-base", args.timeout),
            session.screen_text()[-600:],
        )
        thread_after, pin_after = read_thread(home)
        check(
            "cancelled flow left the thread unchanged",
            thread_after == thread and pin_after == pin,
            f"{thread_after} pin={pin_after} before {thread} pin={pin}",
        )

        # 8. Left/Esc back-out leaves the thread unchanged.
        session.type(b"/switch codex\r", 0.5)
        check("profile step for back-out", session.wait("Switch profile: codex", args.timeout))
        session.type(b"\x1b[B\x1b[A\r", 0.5)
        check("model step for back-out", session.wait("Model: codex, profile work", args.timeout))
        session.type(b"\x1b[D", 0.5)
        check(
            "left returns to the profile step",
            session.wait("Switch profile: codex", args.timeout)
            and "❯ ● work" in session.screen_text(),
            session.screen_text()[-600:],
        )
        session.type(b"\x1b", 0.5)
        check(
            "escape returns to the harness list",
            session.wait("Switch harness", args.timeout)
            and session.wait_gone("Switch profile: codex", args.timeout),
            session.screen_text()[-600:],
        )
        session.type(b"\x1b[B\x1b[A", 0.3)
        session.type(b"\x1b", 0.5)
        check(
            "escape closes the picker",
            session.wait_gone("Switch harness", args.timeout),
            session.screen_text()[-600:],
        )
        thread_after, pin_after = read_thread(home)
        check(
            "back-out left the thread unchanged",
            thread_after == thread and pin_after == pin,
            f"{thread_after} pin={pin_after}",
        )

        # 9. A cancelled flow must not label `/model` with its profile.
        session.type(b"/model\r", 0.5)
        check("model provider picker", session.wait("Model: choose a harness", args.timeout))
        session.type(b"\x1b[B\x1b[A\r", 0.5)
        check(
            "model picker for codex",
            session.wait("Model: codex,", args.timeout),
            session.screen_text()[-1400:],
        )
        (evidence / "model-picker-after-switch-screen.txt").write_text(
            session.screen_text() + "\n"
        )
        pump(session.master, 0.3, session.transcript)
        screen = session.screen_text()
        header = next((line for line in screen.splitlines() if "Model: codex," in line), "")
        check(
            "model picker has no stale profile label",
            bool(header) and "profile" not in header,
            header or screen[-600:],
        )
        session.type(b"\x1b", 0.4)
        exit_code = session.quit()
        completed_transcript.extend(session.transcript)
        session = None
        check("tui exit", exit_code == 0, f"exit {exit_code}")
    except Exception as failure:
        errors.append(f"exception: {failure!r}")
    finally:
        if session is not None:
            completed_transcript.extend(session.transcript)
            session.abort()
        try:
            (evidence / "transcript.raw").write_bytes(bytes(completed_transcript))
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "checks": checks,
        "errors": errors,
        "passed": bool(checks) and all(checks.values()) and not errors,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
