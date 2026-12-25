#!/usr/bin/env python3
"""Prove native Codex profile switching in the real TUI and coordinator.

The fake `codex` on PATH records its argv, the internal marker environment,
and the `thread/start` / `turn/start` params, then answers one small turn. The
probe switches a Baton profile to `litellm-ergo`, proves the flags and markers
reach the child, proves `baton resume --print` prints them without running
`apiKeyCommand`, switches back to the default profile and proves the base
argv, and finally proves the orchestrate coordinator child receives the same
profile flags across its temporary home.

Zero network, zero provider tokens.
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
)


FAKE_CODEX = '''#!{python}
import json
import os
import sys

log = os.environ.get("BATON_CODEX_PROFILE_LOG")


def record(entry):
    if not log:
        return
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry) + "\\n")
        handle.flush()


spawn_env = {{
    key: value
    for key, value in os.environ.items()
    if key.startswith("BATON_INTERNAL_")
}}
if os.environ.get("BATON_PROBE_RECORD_AUTH") == "1":
    for key in ("OPENAI_API_KEY", "BATON_PROBE_COORDINATOR_KEY", "OPENAI_BASE_URL"):
        if key in os.environ:
            spawn_env[key] = os.environ[key]

record({{"event": "spawn", "argv": sys.argv[1:], "env": spawn_env}})

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


native_id = "fake-profile-codex"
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
        record({{"event": "thread/start", "params": frame.get("params")}})
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"thread": {{"id": native_id, "path": None}}}}}})
    elif method == "thread/resume":
        record({{"event": "thread/resume", "params": frame.get("params")}})
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{}}}})
    elif method == "model/list":
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"data": [], "nextCursor": None}}}})
    elif method == "turn/start":
        record({{"event": "turn/start", "params": frame.get("params")}})
        turn_id = "fake-profile-turn"
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{"turn": {{"id": turn_id, "status": "inProgress"}}}}}})
        send({{
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {{"threadId": native_id, "turnId": turn_id, "itemId": "fake-profile-message", "delta": json.dumps({{"reply": "PROFILE_OK"}})}},
        }})
        send({{
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {{"threadId": native_id, "turn": {{"id": turn_id, "status": "completed", "items": [{{"type": "agentMessage", "id": "fake-profile-message", "text": json.dumps({{"reply": "PROFILE_OK"}})}}]}}}},
        }})
    elif request_id is not None:
        send({{"jsonrpc": "2.0", "id": request_id, "result": {{}}}})
'''


def fnv1a64(args: list[str]) -> str:
    value = 0xCBF29CE484222325
    for arg in args:
        encoded = arg.encode("utf-8")
        for byte in len(encoded).to_bytes(8, "big") + encoded:
            value ^= byte
            value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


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


class TuiSession:
    def __init__(self, binary: Path, home: Path, workdir: Path, env: dict[str, str], width: int, height: int):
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

    def type(self, text: bytes, seconds: float = 0.5) -> None:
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

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-codex-profile-"))
    home = root / "home"
    codex_home = root / "codex-home"
    workdir = root / "work"
    tools = root / "tools"
    log = root / "spawn-log.jsonl"
    resume_log = root / "resume-print.txt"
    api_marker = root / "api-key-command-ran"
    evidence = Path(args.evidence_dir) / f"codex-profile-{int(time.time())}"
    for directory in (home, codex_home, workdir, tools, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    fake = tools / "codex"
    fake.write_text(FAKE_CODEX.format(python=sys.executable))
    fake.chmod(0o755)
    (codex_home / "config.toml").write_text('model = "gpt-base"\n')
    (codex_home / "litellm-ergo.config.toml").write_text(
        'model_provider = "litellm"\nmodel = "gpt-6.4"\n'
    )

    profile_config = {
        "defaultProvider": "codex",
        "defaultMode": "single",
        "profiles": {
            "codex": {
                "litellm-ergo": {
                    "mode": "subscription",
                    "codexProfile": "litellm-ergo",
                }
            }
        },
    }
    (home / "config.json").write_text(json.dumps(profile_config) + "\n")

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["CODEX_HOME"] = str(codex_home)
    env["BATON_CODEX_PROFILE_LOG"] = str(log)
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
        # 1. TUI: switch to litellm-ergo and run one turn.
        session = TuiSession(binary, home, workdir, env, args.width, args.height)
        if not session.wait("Ask anything", args.timeout):
            raise RuntimeError("TUI did not show the composer")
        pump(session.master, 1.0, session.transcript)
        session.type(b"/profile codex litellm-ergo\r", 0.8)
        check(
            "profile switch notice",
            session.wait("codex profile set to litellm-ergo", args.timeout),
        )
        session.type(b"hello\r", 0.8)
        check(
            "profile turn reply",
            session.wait("PROFILE_OK", args.timeout),
        )
        (evidence / "tui-profile-turn-screen.txt").write_text(session.screen_text() + "\n")
        exit_code = session.quit()
        completed_transcript.extend(session.transcript)
        session = None
        check("tui exit", exit_code == 0, f"exit {exit_code}")

        entries = read_log(log)
        spawns = [entry for entry in entries if entry.get("event") == "spawn"]
        thread_starts = [entry for entry in entries if entry.get("event") == "thread/start"]
        turn_starts = [entry for entry in entries if entry.get("event") == "turn/start"]
        digest = fnv1a64(['model="gpt-6.4"', 'model_provider="litellm"'])

        profile_spawn = spawns[-1] if spawns else {}
        argv = profile_spawn.get("argv", [])
        check("profile spawn exists", bool(profile_spawn))
        check("app-server last", argv[-1:] == ["app-server"], f"{argv}")
        check(
            "profile flags before app-server",
            "-c" in argv
            and 'model="gpt-6.4"' in argv
            and 'model_provider="litellm"' in argv
            and argv.index("-c") < argv.index("app-server"),
            f"{argv}",
        )
        spawn_env = profile_spawn.get("env", {})
        check(
            "profile marker env",
            spawn_env.get("BATON_INTERNAL_CODEX_PROFILE") == "litellm-ergo",
            f"{spawn_env}",
        )
        check(
            "profile digest env",
            spawn_env.get("BATON_INTERNAL_CODEX_PROFILE_DIGEST") == digest,
            f"{spawn_env}",
        )
        check(
            "thread/start model",
            bool(thread_starts) and thread_starts[0]["params"].get("model") == "gpt-6.4",
            f"{thread_starts[:1]}",
        )
        check(
            "turn/start payload",
            bool(turn_starts)
            and turn_starts[0]["params"].get("model") == "gpt-6.4"
            and turn_starts[0]["params"].get("summary") == "detailed",
            f"{turn_starts[:1]}",
        )
        (evidence / "spawn-log.jsonl").write_text(log.read_text() if log.is_file() else "")

        # 2. baton resume --print proves the flags without running apiKeyCommand.
        resume_config = {
            "defaultProvider": "codex",
            "defaultMode": "single",
            "activeProfiles": {"codex": "litellm-ergo"},
            "profiles": {
                "codex": {
                    "litellm-ergo": {
                        "mode": "api",
                        "apiKeyEnv": "BATON_PROBE_ABSENT_PROFILE_KEY",
                        "codexProfile": "litellm-ergo",
                        "apiKeyCommand": ["sh", "-c", f"touch {api_marker}"],
                    }
                }
            },
        }
        (home / "config.json").write_text(json.dumps(resume_config) + "\n")
        resume = subprocess.run(
            [str(binary), "-C", str(workdir), "resume", "--print"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        resume_log.write_text(
            f"exit={resume.returncode}\nstdout={resume.stdout}\nstderr={resume.stderr}\n"
        )
        check("resume --print exit", resume.returncode == 0, resume.stderr.strip())
        check(
            "resume --print flags",
            'model="gpt-6.4"' in resume.stdout
            and 'model_provider="litellm"' in resume.stdout,
            resume.stdout.strip(),
        )
        check(
            "resume --print avoids apiKeyCommand",
            not api_marker.exists(),
            "the apiKeyCommand marker file was created",
        )

        # 3. TUI: switch back to the default profile and prove the base argv.
        (home / "config.json").write_text(json.dumps(profile_config) + "\n")
        log.write_text("")
        session = TuiSession(binary, home, workdir, env, args.width, args.height)
        if not session.wait("Ask anything", args.timeout):
            raise RuntimeError("second TUI did not show the composer")
        pump(session.master, 1.0, session.transcript)
        session.type(b"/profile codex default\r", 0.8)
        check(
            "profile clear notice",
            session.wait("codex profile set to default", args.timeout),
        )
        session.type(b"again\r", 0.8)
        check("base turn reply", session.wait("PROFILE_OK", args.timeout))
        (evidence / "tui-base-turn-screen.txt").write_text(session.screen_text() + "\n")
        exit_code = session.quit()
        completed_transcript.extend(session.transcript)
        session = None
        check("second tui exit", exit_code == 0, f"exit {exit_code}")

        base_entries = read_log(log)
        base_spawns = [entry for entry in base_entries if entry.get("event") == "spawn"]
        base_spawn = base_spawns[0] if base_spawns else {}
        base_argv = base_spawn.get("argv", [])
        check("base spawn exists", bool(base_spawn))
        check("base argv has no profile flags", base_argv == ["app-server"], f"{base_argv}")
        check(
            "base env has no profile markers",
            base_spawn.get("env", {}) == {},
            f"{base_spawn.get('env', {})}",
        )
        (evidence / "base-spawn-log.jsonl").write_text(
            log.read_text() if log.is_file() else ""
        )

        # 4. Orchestrate --plan-only: the coordinator child receives the profile.
        coordinator_home = root / "orchestrate-home"
        coordinator_repo = root / "orchestrate-repo"
        coordinator_home.mkdir(parents=True, exist_ok=True)
        coordinator_repo.mkdir(parents=True, exist_ok=True)
        (coordinator_home / "config.json").write_text(
            json.dumps(
                {
                    "defaultProvider": "codex",
                    "defaultMode": "single",
                    "activeProfiles": {"codex": "litellm-ergo"},
                    "profiles": {
                        "codex": {
                            "litellm-ergo": {
                                "mode": "api",
                                "apiKeyEnv": "BATON_PROBE_COORDINATOR_KEY",
                                "apiEnv": {
                                    "OPENAI_BASE_URL": "https://probe.invalid/v1",
                                    "OPENAI_API_KEY": "probe-recipe-key"
                                },
                                "codexProfile": "litellm-ergo",
                            }
                        }
                    },
                }
            )
            + "\n"
        )
        (coordinator_home / "roles.json").write_text(
            json.dumps(
                {
                    "schema_version": 1,
                    "roles": {"planner": {"provider": "codex", "model": "gpt-6.4"}},
                }
            )
            + "\n"
        )
        coordinator_log = root / "coordinator-spawn-log.jsonl"
        coordinator_env = env.copy()
        coordinator_env["BATON_HOME"] = str(coordinator_home)
        coordinator_env["BATON_CODEX_PROFILE_LOG"] = str(coordinator_log)
        coordinator_env["BATON_PROBE_COORDINATOR_KEY"] = "probe-coordinator-key"
        coordinator_env["BATON_PROBE_RECORD_AUTH"] = "1"
        orchestrate = subprocess.run(
            [str(binary), "-C", str(coordinator_repo), "orchestrate", "--plan-only", "probe goal"],
            env=coordinator_env,
            capture_output=True,
            text=True,
            timeout=90,
        )
        (evidence / "orchestrate.log").write_text(
            f"exit={orchestrate.returncode}\nstdout={orchestrate.stdout}\nstderr={orchestrate.stderr}\n"
        )
        coordinator_entries = read_log(coordinator_log)
        coordinator_spawns = [
            entry for entry in coordinator_entries if entry.get("event") == "spawn"
        ]
        coordinator_spawn = coordinator_spawns[0] if coordinator_spawns else {}
        coordinator_argv = coordinator_spawn.get("argv", [])
        check("coordinator spawn exists", bool(coordinator_spawn), f"{orchestrate.stderr}")
        check(
            "coordinator profile flags",
            "-c" in coordinator_argv
            and 'model="gpt-6.4"' in coordinator_argv
            and 'model_provider="litellm"' in coordinator_argv
            and coordinator_argv[-1:] == ["app-server"],
            f"{coordinator_argv}",
        )
        coordinator_spawn_env = coordinator_spawn.get("env", {})
        check(
            "coordinator profile markers",
            coordinator_spawn_env.get("BATON_INTERNAL_CODEX_PROFILE")
            == "litellm-ergo",
            f"{coordinator_spawn_env}",
        )
        check(
            "coordinator recipe key bridge",
            coordinator_spawn_env.get("OPENAI_API_KEY") == "probe-recipe-key",
            f"{coordinator_spawn_env}",
        )
        check(
            "coordinator key variable bridge",
            coordinator_spawn_env.get("BATON_PROBE_COORDINATOR_KEY")
            == "probe-recipe-key",
            f"{coordinator_spawn_env}",
        )
        check(
            "coordinator api env bridge",
            coordinator_spawn_env.get("OPENAI_BASE_URL") == "https://probe.invalid/v1",
            f"{coordinator_spawn_env}",
        )
        check(
            "orchestrate exit",
            orchestrate.returncode == 0,
            orchestrate.stderr.strip(),
        )
    except Exception as caught:  # noqa: BLE001
        errors.append(str(caught))
    finally:
        if session is not None:
            session.abort()
            completed_transcript.extend(session.transcript)
        passed = bool(checks) and all(checks.values()) and not errors
        (evidence / "transcript.raw").write_bytes(bytes(completed_transcript))
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": checks,
            "errors": errors,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
