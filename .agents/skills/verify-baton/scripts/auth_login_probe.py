#!/usr/bin/env python3
"""Prove the `/auth` and `/login` surfaces run that harness's own sign-in.

A fake harness binary stands in for the real one, records the arguments it
received, and exits cleanly. The probe drives the real TUI through a PTY and
requires the finished notice on screen. `/auth` must also write the billing
mode; `/login` must leave it absent. The `picker-*` surfaces drive the bare
menus instead of a typed command: `picker-auth` selects the subscription row,
`picker-login` selects a sign-in row, and `picker-api` selects the API row and
requires the five credential sources without writing a mode. Antigravity's fake
`agy` speaks just enough ACP to answer `initialize` and `authenticate`, so the
probe also proves the Google sign-in request names `oauth-personal`. It spends
no tokens and never touches the real store.
"""

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(
    binary: str, timeout: float, evidence: Path, provider: str, mode: str, surface: str
) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-auth-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-auth-cwd-"))
    shim = Path(tempfile.mkdtemp(prefix="baton-auth-shim-"))
    args_log = shim / "harness-args"
    auth_log = shim / "auth-request"
    env_log = shim / "harness-env"
    fake_command = {
        "codex": ("codex", ["login"]),
        "claude": ("claude", ["auth", "login", "--claudeai"]),
        "cursor": ("cursor-agent", ["login"]),
        "grok": ("grok", ["login", "--oauth"]),
        "opencode": ("opencode", ["auth", "login"]),
        "antigravity": ("agy", []),
    }[provider]
    program, expected_args = fake_command
    fake = shim / program
    if provider == "antigravity":
        fake.write_text(
            "#!/bin/sh\n"
            "printf '%s\\n' \"$@\" > \"$BATON_AUTH_ARGS\"\n"
            "IFS= read -r init || exit 1\n"
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}'\n"
            "IFS= read -r auth || exit 1\n"
            "printf '%s\\n' \"$auth\" > \"$BATON_AUTH_REQUEST\"\n"
            "printf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"_meta\":{\"antigravity\":{\"tier\":{\"name\":\"Google AI Pro\"}}}}}'\n"
            "exit 0\n"
        )
    else:
        fake.write_text(
            "#!/bin/sh\n"
            "printf '%s\\n' \"$@\" > \"$BATON_AUTH_ARGS\"\n"
            "printf '%s\\n' \"${NO_OPEN_BROWSER-<unset>}\" > \"$BATON_AUTH_ENV\"\n"
            "echo 'fake harness login'\n"
            "exit 0\n"
        )
    fake.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_AUTH_ARGS"] = str(args_log)
    env["BATON_AUTH_REQUEST"] = str(auth_log)
    env["BATON_AUTH_ENV"] = str(env_log)
    env["NO_OPEN_BROWSER"] = "1"
    env["PATH"] = f"{shim}:{env.get('PATH', '')}"
    result: dict = {
        "provider": provider,
        "surface": surface,
        "mode": mode,
        "expected_command": [program, *expected_args],
    }
    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            child_env = env.copy()
            child_env["TERM"] = "xterm-256color"
            argv = [binary]
            if surface == "cli-auth":
                argv += ["auth", provider, mode]
            elif surface == "cli-login":
                argv += ["login", provider]
            os.execvpe(binary, argv, child_env)

        transcript = bytearray()

        def screen_text() -> str:
            screen = probe.Screen(120, 34)
            screen.feed(bytes(transcript).decode("utf-8", "replace"))
            return "\n".join(screen.lines())

        if surface in ("cli-auth", "cli-login"):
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
                raise RuntimeError("CLI login did not exit before the timeout")
            # The child can write its last notice and exit between the loop
            # read and waitpid. Drain the buffered output before checking it.
            transcript.extend(probe.read_available(master))
            final = bytes(transcript).decode("utf-8", "replace")
            (evidence / "auth-login-screen.txt").write_text(final + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            recorded = args_log.read_text().splitlines() if args_log.exists() else []
            config = (
                json.loads((home / "config.json").read_text())
                if (home / "config.json").exists()
                else {}
            )
            modes = config.get(provider, {})
            if provider == "antigravity":
                request = (
                    json.loads(auth_log.read_text()) if auth_log.exists() else {}
                )
                command_ok = (
                    recorded[:1] == ["acp"]
                    and "--gemini-dir" in recorded
                    and "--app-data-dir" in recorded
                    and request.get("method") == "authenticate"
                    and request.get("params", {}).get("methodId") == "oauth-personal"
                )
            else:
                command_ok = recorded == expected_args
            browser_env = env_log.read_text().strip() if env_log.exists() else ""
            mode_ok = (
                modes.get("mode") == mode
                if surface == "cli-auth"
                else modes.get("mode") is None
            )
            result.update(
                {
                    "recorded_args": recorded,
                    "written_mode": modes.get("mode"),
                    "exit_code": exit_code,
                    "command_ok": command_ok,
                    "mode_ok": mode_ok,
                    "browser_suppression": browser_env,
                    "billing_notice": f"{provider} billing set to {mode}" in final,
                }
            )
            result["passed"] = (
                exit_code == 0
                and command_ok
                and mode_ok
                and (surface != "cli-auth" or result["billing_notice"])
                and (provider != "cursor" or browser_env == "<unset>")
            )
            if not result["passed"]:
                result["screen"] = final
            return result

        probe.set_size(master, 120, 34)
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            (evidence / "timeout-screen.txt").write_text(screen_text() + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 3.0, transcript)

        provider_row = {
            "claude": 0,
            "codex": 1,
            "cursor": 2,
            "grok": 3,
            "opencode": 4,
            "antigravity": 5,
        }[provider]

        def wait_screen(needle: str, seconds: float | None = None) -> str:
            deadline = time.time() + (timeout if seconds is None else seconds)
            text = ""
            while time.time() < deadline:
                data = probe.read_available(master)
                if data:
                    transcript.extend(data)
                text = screen_text()
                if needle in text:
                    return text
                time.sleep(0.05)
            # Keep the screen that failed the wait. Cleanup removes the
            # temporary home and shim, so the evidence must be written first.
            (evidence / "timeout-screen.txt").write_text(text + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            raise RuntimeError(f"screen never showed {needle!r}: {text[-2000:]}")

        if surface in ("picker-auth", "picker-login", "picker-api"):
            os.write(master, b"/login\r" if surface == "picker-login" else b"/auth\r")
            if surface == "picker-login":
                wait_screen("sign in |")
                target = provider_row
            elif surface == "picker-auth":
                wait_screen("billing mode |")
                target = provider_row * 2
            else:
                wait_screen("billing mode |")
                target = provider_row * 2 + 1
            for _ in range(target):
                os.write(master, b"\x1b[B")
                probe.pump(master, 0.08, transcript)
            # This PTY reports presses only, so the Enter that opened the
            # picker arms the transition guard until another key ends it.
            # A down-up pair keeps the same row and clears the guard.
            os.write(master, b"\x1b[B")
            probe.pump(master, 0.08, transcript)
            os.write(master, b"\x1b[A")
            probe.pump(master, 0.08, transcript)
            os.write(master, b"\r")
            if surface == "picker-api":
                wait_screen(f"api credentials | {provider}")
                # The picker paints rows after the header. Wait for the last
                # source row before capturing so a partial frame is not read
                # as a missing row.
                picker = wait_screen("third-party endpoint")
                (evidence / "auth-api-picker-screen.txt").write_text(picker + "\n")
                (evidence / "transcript.raw").write_bytes(bytes(transcript))
                expected_rows = [
                    "direct API key",
                    "Amazon Bedrock",
                    "Vercel AI Gateway",
                    "Azure OpenAI",
                    "third-party endpoint",
                ]
                missing_rows = [row for row in expected_rows if row not in picker]
                os.write(master, b"\x1b")
                probe.pump(master, 0.3, transcript)
                os.write(master, b"/quit\r")
                probe.pump(master, 0.5, transcript)
                exit_code = probe.reap(pid, 5)
                pid = None
                config = (
                    json.loads((home / "config.json").read_text())
                    if (home / "config.json").exists()
                    else {}
                )
                modes = config.get(provider, {})
                result.update(
                    {
                        "picker_rows": expected_rows,
                        "missing_rows": missing_rows,
                        "written_mode": modes.get("mode"),
                        "exit_code": exit_code,
                    }
                )
                result["passed"] = (
                    exit_code == 0
                    and not missing_rows
                    and modes.get("mode") is None
                )
                if not result["passed"]:
                    result["screen"] = picker
                return result

            final = wait_screen("login finished")
            probe.pump(master, 0.5, transcript)
            final = screen_text()
            (evidence / "auth-login-screen.txt").write_text(final + "\n")
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
            os.write(master, b"/quit\r")
            probe.pump(master, 0.5, transcript)
            exit_code = probe.reap(pid, 5)
            pid = None
            recorded = args_log.read_text().splitlines() if args_log.exists() else []
            config = (
                json.loads((home / "config.json").read_text())
                if (home / "config.json").exists()
                else {}
            )
            modes = config.get(provider, {})
            if provider == "antigravity":
                request = (
                    json.loads(auth_log.read_text()) if auth_log.exists() else {}
                )
                command_ok = (
                    recorded[:1] == ["acp"]
                    and "--gemini-dir" in recorded
                    and "--app-data-dir" in recorded
                    and request.get("method") == "authenticate"
                    and request.get("params", {}).get("methodId") == "oauth-personal"
                )
            else:
                command_ok = recorded == expected_args
            browser_env = env_log.read_text().strip() if env_log.exists() else ""
            mode_ok = (
                modes.get("mode") == "subscription"
                if surface == "picker-auth"
                else modes.get("mode") is None
            )
            result.update(
                {
                    "recorded_args": recorded,
                    "written_mode": modes.get("mode"),
                    "notice_finished": "login finished" in final,
                    "exit_code": exit_code,
                    "command_ok": command_ok,
                    "browser_suppression": browser_env,
                    "mode_ok": mode_ok,
                }
            )
            result["passed"] = (
                exit_code == 0
                and command_ok
                and mode_ok
                and "login finished" in final
                and (provider != "cursor" or browser_env == "<unset>")
            )
            if not result["passed"]:
                result["screen"] = final
            return result

        command = f"/{surface} {provider}"
        if surface == "auth":
            command += f" {mode}"
        os.write(master, f"{command}\r".encode())
        deadline = time.time() + timeout
        final = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            final = screen_text()
            if "login finished" in final or "login failed" in final:
                break
            time.sleep(0.1)
        probe.pump(master, 0.5, transcript)
        final = screen_text()
        (evidence / "auth-login-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        pid = None

        recorded = args_log.read_text().splitlines() if args_log.exists() else []
        config = (
            json.loads((home / "config.json").read_text())
            if (home / "config.json").exists()
            else {}
        )
        modes = config.get(provider, {})
        if provider == "antigravity":
            request = (
                json.loads(auth_log.read_text()) if auth_log.exists() else {}
            )
            command_ok = (
                recorded[:1] == ["acp"]
                and "--gemini-dir" in recorded
                and "--app-data-dir" in recorded
                and request.get("method") == "authenticate"
                and request.get("params", {}).get("methodId") == "oauth-personal"
            )
        else:
            command_ok = recorded == expected_args
        browser_env = env_log.read_text().strip() if env_log.exists() else ""
        result.update(
            {
                "recorded_args": recorded,
                "written_mode": modes.get("mode"),
                "notice_finished": "login finished" in final,
                "exit_code": exit_code,
                "command_ok": command_ok,
                "browser_suppression": browser_env,
            }
        )
        # `/login` signs in only; it never writes a billing mode.
        mode_ok = (
            modes.get("mode") == mode if surface == "auth" else modes.get("mode") is None
        )
        result["mode_ok"] = mode_ok
        result["passed"] = (
            exit_code == 0
            and command_ok
            and mode_ok
            and "login finished" in final
            and (provider != "cursor" or browser_env == "<unset>")
        )
        if not result["passed"]:
            result["screen"] = final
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
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(cwd, ignore_errors=True)
        shutil.rmtree(shim, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument(
        "--provider",
        default="codex",
        choices=["codex", "claude", "cursor", "grok", "opencode", "antigravity"],
    )
    parser.add_argument("--mode", default="subscription")
    parser.add_argument(
        "--surface",
        default="auth",
        choices=[
            "auth",
            "login",
            "cli-auth",
            "cli-login",
            "picker-auth",
            "picker-login",
            "picker-api",
        ],
    )
    args = parser.parse_args()

    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / (
        f"auth-login-{int(time.time())}-{args.surface}-{args.provider}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(
            binary, args.timeout, evidence, args.provider, args.mode, args.surface
        )
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
