#!/usr/bin/env python3
"""Prove the interactive `/auth` API credential flow in the real TUI.

The probe drives `/auth <provider> api`, walks the source submenu, fills the
guided form, and checks the stored `config.json`. It covers the direct key,
Vercel AI Gateway, and Amazon Bedrock recipes. Keys are typed into masked
fields and the probe fails if any raw key reaches the screen or the transcript.
It spends no tokens and never touches the real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import stat
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


class Drive:
    def __init__(
        self, binary: str, home: Path, cwd: Path, extra_env: dict[str, str] | None = None
    ) -> None:
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        if extra_env:
            env.update(extra_env)
        self.home = home
        self.transcript = bytearray()
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(binary, [binary], env)
        self.pid = pid
        self.master = master
        probe.set_size(master, 120, 40)

    def screen(self) -> str:
        screen = probe.Screen(120, 40)
        screen.feed(bytes(self.transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def pump(self, seconds: float) -> None:
        probe.pump(self.master, seconds, self.transcript)

    def write(self, data: bytes, seconds: float = 0.2) -> None:
        os.write(self.master, data)
        self.pump(seconds)

    def selected_line(self) -> str:
        for line in self.screen().splitlines():
            if "❯" in line:
                return line
        return ""

    def select(self, needle: str, steps: int = 10) -> None:
        for _ in range(steps):
            if needle in self.selected_line():
                # A view transition arms a one-second guard for the key that
                # caused it. A different key ends the guard, so an already
                # selected first row still gets one before the caller's Enter.
                self.write(b"\x1b[B", 0.05)
                self.write(b"\x1b[A", 0.05)
                return
            self.write(b"\x1b[B", 0.15)
        raise RuntimeError(f"source row never selected: {needle}")

    def wait_for(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = probe.read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle in self.screen():
                return True
            time.sleep(0.1)
        return False

    def quit(self) -> int:
        self.write(b"/quit\r", 0.5)
        return probe.reap(self.pid, 5)

    def close(self) -> None:
        try:
            os.kill(self.pid, signal.SIGKILL)
        except OSError:
            pass
        try:
            os.waitpid(self.pid, 0)
        except OSError:
            pass
        try:
            os.close(self.master)
        except OSError:
            pass


def install_fake_keychain(home: Path) -> tuple[Path, dict[str, str]]:
    root = home / "keychain"
    root.mkdir(parents=True, exist_ok=True)
    script = home / "security"
    script.write_text(
        "#!/bin/sh\n"
        f"root='{root}'\n"
        "command=\"$1\"\n"
        "shift\n"
        "account=''\n"
        "while [ $# -gt 0 ]; do\n"
        "  case \"$1\" in\n"
        "    -a) account=\"$2\"; shift 2 ;;\n"
        "    -w) shift ;;\n"
        "    *) shift ;;\n"
        "  esac\n"
        "done\n"
        "case \"$command\" in\n"
        "  add-generic-password)\n"
        "    IFS= read -r first\n"
        "    IFS= read -r second\n"
        "    [ \"$first\" = \"$second\" ] || exit 1\n"
        "    printf '%s' \"$first\" > \"$root/$account\" ;;\n"
        "  find-generic-password)\n"
        "    [ -f \"$root/$account\" ] || exit 44\n"
        "    cat \"$root/$account\" ;;\n"
        "  delete-generic-password)\n"
        "    [ -f \"$root/$account\" ] || exit 44\n"
        "    rm -f \"$root/$account\" ;;\n"
        "  *) exit 2 ;;\n"
        "esac\n"
    )
    script.chmod(0o755)
    return root, {
        "BATON_KEYCHAIN_COMMAND": str(script),
        "BATON_KEYCHAIN_KIND": "security",
    }


def keychain_account(entry: dict) -> str:
    account = entry.get("apiKeyKeychain")
    if not account:
        raise RuntimeError(f"keychain account not stored: {entry}")
    if entry.get("api_key"):
        raise RuntimeError(f"an inline key survived keychain storage: {entry}")
    return account


def assert_keychain_secret(root: Path, account: str, secret: str) -> None:
    path = root / account
    if not path.exists():
        raise RuntimeError(f"keychain item missing: {account}")
    if path.read_text() != secret:
        raise RuntimeError(f"keychain item has the wrong value: {account}")


def read_config(home: Path) -> dict:
    path = home / "config.json"
    if not path.exists():
        return {}
    return json.loads(path.read_text())


def run(binary: str, evidence: Path, timeout: float) -> dict:
    home = Path(tempfile.mkdtemp(prefix="baton-auth-api-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-auth-api-cwd-"))
    direct_key = "probe-direct-key-123"
    gateway_key = "gw-probe-456"
    azure_key = "azure-probe-key-789"
    third_party_key = "third-party-probe-key-321"
    profile_key = "profile-probe-key"
    steps: list[str] = []
    drive: Drive | None = None
    try:
        (home / "config.json").write_text(
            json.dumps(
                {
                    "codex": {"apiKeyEnv": "BATON_PROBE_ABSENT_CODEX_KEY"},
                    "profiles": {
                        "codex": {
                            "work": {
                                "mode": "subscription",
                                "apiKeyEnv": "BATON_PROBE_ABSENT_WORK_KEY",
                            }
                        }
                    },
                }
            )
            + "\n"
        )
        keychain_root, keychain_env = install_fake_keychain(home)
        drive = Drive(binary, home, cwd, keychain_env)
        if not probe.wait_for(drive.master, "Ask anything", timeout, drive.transcript):
            raise RuntimeError("TUI never became ready")
        drive.pump(3.0)

        drive.write(b"/auth codex api\r", 0.6)
        if not drive.wait_for("Credentials: codex", timeout):
            raise RuntimeError("the API source picker did not open")
        picker = drive.screen()
        for row in [
            "direct API key",
            "Amazon Bedrock  unavailable: Bedrock is a Claude deployment only",
            "Vercel AI Gateway",
            "Azure OpenAI",
            "third-party endpoint",
        ]:
            if row not in picker:
                raise RuntimeError(f"source picker missing row: {row}")
        steps.append("picker")

        drive.select("direct API key")
        drive.write(b"\r", 0.4)
        if "api key" not in drive.screen():
            raise RuntimeError("the direct key form did not open")
        drive.write(direct_key.encode(), 0.4)
        form = drive.screen()
        if direct_key in bytes(drive.transcript).decode("utf-8", "replace"):
            raise RuntimeError("the raw key reached the terminal")
        if "*" not in form:
            raise RuntimeError("the key field was not masked")
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (direct API key)", timeout):
            raise RuntimeError("the direct key was not saved")
        config = read_config(home)
        entry = config.get("codex", {})
        if entry.get("mode") != "api":
            raise RuntimeError(f"direct mode not stored: {entry}")
        direct_account = keychain_account(entry)
        assert_keychain_secret(keychain_root, direct_account, direct_key)
        if entry.get("apiSource") != "direct":
            raise RuntimeError(f"direct source not stored: {entry}")
        steps.append("direct")

        drive.write(b"/auth codex api\r", 0.6)
        if not drive.wait_for("api credentials", timeout):
            raise RuntimeError("the picker did not reopen")
        drive.select("Vercel AI Gateway")
        drive.write(b"\r", 0.4)
        drive.write(gateway_key.encode(), 0.4)
        gateway_form = drive.screen()
        if gateway_key in gateway_form:
            raise RuntimeError("the raw gateway key reached the terminal")
        if "*" not in gateway_form:
            raise RuntimeError("the gateway key field was not masked")
        drive.write(b"\r", 0.4)
        if "https://ai-gateway.vercel.sh/v1" not in drive.screen():
            raise RuntimeError("the gateway endpoint was not prefilled")
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (Vercel AI Gateway)", timeout):
            raise RuntimeError("the gateway recipe was not saved")
        entry = read_config(home).get("codex", {})
        gateway_account = keychain_account(entry)
        assert_keychain_secret(keychain_root, gateway_account, gateway_key)
        if (keychain_root / direct_account).exists():
            raise RuntimeError("the replaced direct key was not deleted")
        if entry.get("apiEnv", {}).get("OPENAI_BASE_URL") != "https://ai-gateway.vercel.sh/v1":
            raise RuntimeError(f"gateway endpoint not stored: {entry}")
        steps.append("vercel")

        drive.write(b"/auth claude api\r", 0.6)
        if not drive.wait_for("Credentials: claude,", timeout):
            raise RuntimeError("the claude picker did not open")
        drive.select("Amazon Bedrock")
        drive.write(b"\r", 0.4)
        drive.write(b"us-east-1", 0.3)
        drive.write(b"\r", 0.3)
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (Amazon Bedrock)", timeout):
            raise RuntimeError("the bedrock recipe was not saved")
        entry = read_config(home).get("claude", {})
        if entry.get("mode") != "api" or entry.get("api_key") or entry.get("apiKeyKeychain"):
            raise RuntimeError(f"bedrock entry is wrong: {entry}")
        if entry.get("apiEnv", {}).get("AWS_REGION") != "us-east-1":
            raise RuntimeError(f"bedrock region not stored: {entry}")
        if entry.get("apiEnv", {}).get("CLAUDE_CODE_USE_BEDROCK") != "1":
            raise RuntimeError(f"bedrock flag not stored: {entry}")
        steps.append("bedrock")

        azure_endpoint = "https://probe.openai.azure.com"
        drive.write(b"/auth codex api\r", 0.6)
        if not drive.wait_for("Credentials: codex", timeout):
            raise RuntimeError("the picker did not reopen for azure")
        drive.select("Azure OpenAI")
        drive.write(b"\r", 0.4)
        drive.write(azure_key.encode(), 0.4)
        if azure_key in drive.screen():
            raise RuntimeError("the raw azure key reached the terminal")
        drive.write(b"\r", 0.4)
        drive.write(azure_endpoint.encode(), 0.4)
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (Azure OpenAI)", timeout):
            raise RuntimeError("the azure recipe was not saved")
        entry = read_config(home).get("codex", {})
        if entry.get("mode") != "api":
            raise RuntimeError(f"azure entry is wrong: {entry}")
        azure_account = keychain_account(entry)
        assert_keychain_secret(keychain_root, azure_account, azure_key)
        if (keychain_root / gateway_account).exists():
            raise RuntimeError("the replaced gateway key was not deleted")
        if entry.get("apiSource") != "azure":
            raise RuntimeError(f"azure source not stored: {entry}")
        azure_env = entry.get("apiEnv", {})
        if azure_env.get("AZURE_OPENAI_ENDPOINT") != azure_endpoint:
            raise RuntimeError(f"azure endpoint not stored: {entry}")
        if azure_env.get("OPENAI_BASE_URL") != azure_endpoint:
            raise RuntimeError(f"azure base url not stored: {entry}")
        steps.append("azure")

        third_party_endpoint = "https://probe.example.com/v1"
        drive.write(b"/auth grok api\r", 0.6)
        if not drive.wait_for("Credentials: grok,", timeout):
            raise RuntimeError("the picker did not reopen for third party")
        drive.select("third-party endpoint")
        drive.write(b"\r", 0.4)
        drive.write(third_party_key.encode(), 0.4)
        if third_party_key in drive.screen():
            raise RuntimeError("the raw third-party key reached the terminal")
        drive.write(b"\r", 0.4)
        drive.write(third_party_endpoint.encode(), 0.4)
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (third-party endpoint)", timeout):
            raise RuntimeError("the third-party recipe was not saved")
        entry = read_config(home).get("grok", {})
        if entry.get("mode") != "api":
            raise RuntimeError(f"third-party entry is wrong: {entry}")
        third_party_account = keychain_account(entry)
        assert_keychain_secret(keychain_root, third_party_account, third_party_key)
        if entry.get("apiSource") != "third-party":
            raise RuntimeError(f"third-party source not stored: {entry}")
        if entry.get("api_base_url") != third_party_endpoint:
            raise RuntimeError(f"third-party endpoint not stored: {entry}")
        steps.append("third-party")

        drive.write(b"/profile codex\r", 0.6)
        if not drive.wait_for("Profile: codex,", timeout):
            raise RuntimeError("the profile picker did not open")
        drive.select("work  mode")
        drive.write(b"e", 0.3)
        editor = drive.screen()
        for row in [
            "key variable | BATON_PROBE_ABSENT_WORK_KEY",
            "mode | subscription",
            "codex profile | none",
        ]:
            if row not in editor:
                raise RuntimeError(f"the profile editor is missing row: {row}")
        for _ in range(3):
            drive.write(b"\x1b[B", 0.2)
        drive.write(b"\r", 0.3)
        drive.write(b"\x1b[B", 0.2)
        drive.write(b"\r", 0.4)
        if not drive.wait_for("Credentials: codex", timeout):
            raise RuntimeError("the profile API source picker did not open")
        drive.select("direct API key")
        drive.write(b"\r", 0.3)
        drive.write(profile_key.encode(), 0.3)
        if profile_key in drive.screen():
            raise RuntimeError("the raw profile key reached the terminal")
        drive.write(b"\r", 0.6)
        if not drive.wait_for("api credentials saved (direct API key)", timeout):
            raise RuntimeError("the profile recipe was not saved")
        config = read_config(home)
        work = config.get("profiles", {}).get("codex", {}).get("work", {})
        if work.get("mode") != "api":
            raise RuntimeError(f"profile recipe not stored: {work}")
        profile_account = keychain_account(work)
        assert_keychain_secret(keychain_root, profile_account, profile_key)
        if work.get("apiSource") != "direct":
            raise RuntimeError(f"profile source not stored: {work}")
        provider_entry = config.get("codex", {})
        if provider_entry.get("apiKeyKeychain") != azure_account:
            raise RuntimeError("the profile recipe touched the provider entry")
        if not (keychain_root / azure_account).exists():
            raise RuntimeError("the profile recipe deleted the provider key")
        steps.append("profile")

        exit_code = drive.quit()
        (evidence / "auth-api-screen.txt").write_text(drive.screen() + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(drive.transcript))
        drive = None

        mode = stat.S_IMODE((home / "config.json").stat().st_mode)
        raw = (evidence / "transcript.raw").read_text(errors="replace")
        result = {
            "steps": steps,
            "exit_code": exit_code,
            "config_mode": oct(mode),
            "keychain_accounts": [
                direct_account,
                gateway_account,
                azure_account,
                third_party_account,
                profile_account,
            ],
            "raw_key_on_screen": any(
                key in raw
                for key in (
                    direct_key,
                    gateway_key,
                    azure_key,
                    third_party_key,
                    profile_key,
                )
            ),
            "passed": (
                exit_code == 0
                and steps
                == [
                    "picker",
                    "direct",
                    "vercel",
                    "bedrock",
                    "azure",
                    "third-party",
                    "profile",
                ]
                and mode == 0o600
                and all(
                    key not in raw
                    for key in (
                        direct_key,
                        gateway_key,
                        azure_key,
                        third_party_key,
                        profile_key,
                    )
                )
            ),
        }
        return result
    finally:
        if drive is not None:
            try:
                (evidence / "failure-screen.txt").write_text(drive.screen() + "\n")
                (evidence / "transcript.raw").write_bytes(bytes(drive.transcript))
            except Exception:  # noqa: BLE001 - keep cleanup running
                pass
            drive.close()
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(cwd, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=15.0)
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"auth-api-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, evidence, args.timeout)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
