#!/usr/bin/env python3
"""Prove `/logout` and `baton logout` clear each harness's own sign-in.

Five harnesses expose a logout command. Antigravity has no CLI logout, so Baton
removes its two isolated token files. The probe uses fake harness binaries,
records their arguments, and checks that no billing mode is written.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "tui_probe", HERE.parent / ".agents/skills/verify-baton/scripts/tui_probe.py"
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

PROVIDER_ROWS = {
    "claude": 0,
    "codex": 1,
    "cursor": 2,
    "grok": 3,
    "opencode": 4,
    "antigravity": 5,
}

LOGOUT_COMMANDS = {
    "codex": ("codex", ["logout"]),
    "claude": ("claude", ["auth", "logout"]),
    "cursor": ("cursor-agent", ["logout"]),
    "grok": ("grok", ["logout"]),
    "opencode": ("opencode", ["auth", "logout"]),
    "antigravity": ("agy", []),
}


def antigravity_tokens(home: Path) -> list[Path]:
    profile = home / "antigravity" / "gemini"
    return [
        profile / "antigravity-acp" / "antigravity-oauth-token",
        profile
        / "usage-home"
        / ".gemini"
        / "antigravity-cli"
        / "antigravity-oauth-token",
    ]


def prepare(home: Path, shim: Path, provider: str, args_log: Path) -> None:
    program, _ = LOGOUT_COMMANDS[provider]
    if provider == "antigravity":
        for token in antigravity_tokens(home):
            token.parent.mkdir(parents=True, exist_ok=True)
            token.write_text("probe-token")
        return
    shim.mkdir(parents=True, exist_ok=True)
    fake = shim / program
    fake.write_text(
        "#!/bin/sh\n"
        "printf '%s\\n' \"$@\" > \"$BATON_LOGOUT_ARGS\"\n"
        "echo 'fake harness logout'\n"
        "exit 0\n"
    )
    fake.chmod(0o755)
    _ = args_log


def run(binary: str, timeout: float, evidence: Path, provider: str, surface: str) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-logout-"))
    home = root / "home"
    cwd = root / "cwd"
    shim = root / "shim"
    args_log = shim / "harness-args"
    for directory in (home, cwd, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    prepare(home, shim, provider, args_log)
    program, expected_args = LOGOUT_COMMANDS[provider]
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_LOGOUT_ARGS"] = str(args_log)
    env["PATH"] = f"{shim}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    result: dict = {
        "provider": provider,
        "surface": surface,
        "expected_command": [program, *expected_args],
    }
    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            argv = [binary]
            if surface == "cli-logout":
                argv += ["logout", provider]
            os.execvpe(binary, argv, env)

        transcript = bytearray()

        def screen() -> str:
            parsed = probe.Screen(120, 34)
            parsed.feed(bytes(transcript).decode("utf-8", "replace"))
            return "\n".join(parsed.lines())

        if surface == "cli-logout":
            deadline = time.time() + timeout
            exit_code = None
            while time.time() < deadline:
                data = probe.read_available(master)
                if data:
                    transcript.extend(data)
                done, status = os.waitpid(pid, os.WNOHANG)
                if done:
                    exit_code = os.waitstatus_to_exitcode(status)
                    pid = None
                    break
                time.sleep(0.05)
            if exit_code is None:
                raise RuntimeError("CLI logout did not exit before the timeout")
            transcript.extend(probe.read_available(master))
            final = bytes(transcript).decode("utf-8", "replace")
            (evidence / "logout-screen.txt").write_text(final + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
        else:
            probe.set_size(master, 120, 34)
            if not probe.wait_for(master, "Ask anything", timeout, transcript):
                (evidence / "timeout-screen.txt").write_text(screen() + "\n")
                (evidence / "transcript.raw").write_bytes(bytes(transcript))
                raise RuntimeError("TUI never became ready")
            probe.pump(master, 3.0, transcript)

            def wait_screen(needle: str) -> str:
                deadline = time.time() + timeout
                text = ""
                while time.time() < deadline:
                    data = probe.read_available(master)
                    if data:
                        transcript.extend(data)
                    text = screen()
                    if needle in text:
                        return text
                    time.sleep(0.05)
                (evidence / "timeout-screen.txt").write_text(text + "\n")
                (evidence / "transcript.raw").write_bytes(bytes(transcript))
                raise RuntimeError(f"screen never showed {needle!r}")

            if surface == "picker-logout":
                os.write(master, b"/logout\r")
                wait_screen("sign out |")
                for _ in range(PROVIDER_ROWS[provider]):
                    os.write(master, b"\x1b[B")
                    probe.pump(master, 0.08, transcript)
                os.write(master, b"\r")
            else:
                os.write(master, f"/logout {provider}\r".encode())
            needle = (
                "Antigravity signed out"
                if provider == "antigravity"
                else "logout finished"
            )
            final = wait_screen(needle)
            probe.pump(master, 0.4, transcript)
            final = screen()
            (evidence / "logout-screen.txt").write_text(final + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            os.write(master, b"/quit\r")
            probe.pump(master, 0.5, transcript)
            exit_code = probe.reap(pid, 5)
            pid = None
            _ = final

        recorded = args_log.read_text().splitlines() if args_log.exists() else []
        tokens_removed = all(not path.exists() for path in antigravity_tokens(home))
        command_ok = (
            tokens_removed if provider == "antigravity" else recorded == expected_args
        )
        config = (
            json.loads((home / "config.json").read_text())
            if (home / "config.json").exists()
            else {}
        )
        mode = config.get(provider, {}).get("mode")
        result.update(
            {
                "recorded_args": recorded,
                "tokens_removed": tokens_removed,
                "written_mode": mode,
                "exit_code": exit_code,
                "command_ok": command_ok,
                "mode_ok": mode is None,
            }
        )
        result["passed"] = (
            exit_code == 0 and command_ok and mode is None
        )
        if not result["passed"]:
            result["screen"] = screen()
        return result
    finally:
        if pid is not None:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except OSError:
                pass
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument(
        "--provider",
        default="codex",
        choices=list(PROVIDER_ROWS),
    )
    parser.add_argument(
        "--surface",
        default="logout",
        choices=["logout", "picker-logout", "cli-logout"],
    )
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / (
        f"logout-{int(time.time())}-{args.surface}-{args.provider}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence, args.provider, args.surface)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
