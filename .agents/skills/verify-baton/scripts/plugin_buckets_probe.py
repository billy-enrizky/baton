#!/usr/bin/env python3
"""Prove Claude synced and inline plugin buckets resolve in the TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    if value.get("type") != "user":
        continue
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "PLUGIN_BUCKETS_DONE",
        "session_id": "plugin-buckets-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
'''

ORGANIZATION = "11111111-2222-4333-8444-555555555555"
ACCOUNT = "66666666-7777-4888-9999-aaaaaaaaaaaa"
OTHER_ACCOUNT = "77777777-8888-4999-aaaa-bbbbbbbbbbbb"
GENERATED_PLUGIN_NAME = "0f6a7c9e-1111-4222-8333-444444444444"


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def wait_for_absence(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle not in screen_text(transcript, width, height):
            return True
    return False


def write_skill(root: Path, name: str, description: str) -> Path:
    path = root / name
    path.mkdir(parents=True, exist_ok=True)
    (path / "SKILL.md").write_text(
        f"---\nname: {name}\ndescription: {description}\n---\nRun the skill.\n",
        encoding="utf-8",
    )
    return path


def write_plugin(plugin: Path, name: str, skill: str, description: str) -> None:
    write_skill(plugin / "skills", skill, description)
    manifest = plugin / ".claude-plugin" / "plugin.json"
    manifest.parent.mkdir(parents=True, exist_ok=True)
    manifest.write_text(json.dumps({"name": name}) + "\n", encoding="utf-8")


def write_bucket(claude_home: Path, account: str, suffix: str = "") -> Path:
    synced = claude_home / "plugins" / "synced"
    bucket = synced / f"{ORGANIZATION}_{account}"
    write_plugin(bucket / "pstack", "pstack", f"poteto-mode{suffix}", "synced pstack")
    write_plugin(
        bucket / f"{GENERATED_PLUGIN_NAME}~g2",
        "design",
        f"design-critique{suffix}",
        "synced generation two",
    )
    (bucket / "manifest.json").write_text(
        json.dumps(
            {
                "lastUpdated": 1761990000000,
                "plugins": [
                    {"pluginId": "plugin_01pstack", "name": "pstack"},
                    {
                        "pluginId": "plugin_01design",
                        "name": GENERATED_PLUGIN_NAME,
                        "generation": 2,
                    },
                ],
            }
        )
        + "\n",
        encoding="utf-8",
    )
    synced.mkdir(parents=True, exist_ok=True)
    (synced / f".bucket-{ORGANIZATION}_{account}").write_text("", encoding="utf-8")
    return bucket


def open_skills(master, timeout, transcript, width, height, label: str) -> str:
    if not wait_for_absence(master, "Skills:", timeout, transcript, width, height):
        raise RuntimeError(f"the previous skills picker stayed open before {label}")
    os.write(master, b"/skills\r")
    if not wait_for_screen(master, "Skills:", timeout, transcript, width, height):
        raise RuntimeError(f"the skills picker did not open for {label}")
    pump(master, 0.3, transcript)
    return screen_text(transcript, width, height)


def close_skills(master, timeout, transcript, width, height, label: str) -> None:
    os.write(master, b"\x1b")
    if not wait_for_absence(master, "Skills:", timeout, transcript, width, height):
        raise RuntimeError(f"the skills picker did not close after {label}")


def write_settings(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-plugin-buckets-")).resolve()
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    empty_home = root / "empty"
    inline_plugin = root / "inline-acme"
    for path in (home, project, claude_home, bin_dir, empty_home, inline_plugin):
        path.mkdir(parents=True, exist_ok=True)

    write_bucket(claude_home, ACCOUNT)
    write_bucket(claude_home, OTHER_ACCOUNT, "-other-account")
    write_skill(project / ".claude" / "skills", "project-skill", "project skill")
    (claude_home / ".claude.json").write_text(
        json.dumps(
            {
                "oauthAccount": {
                    "organizationUuid": ORGANIZATION,
                    "accountUuid": ACCOUNT,
                }
            }
        )
        + "\n",
        encoding="utf-8",
    )
    write_plugin(inline_plugin, "acme", "qa", "inline acme")
    write_settings(
        home / "config.json",
        json.dumps(
            {
                "commandOverrides": {
                    "claude": ["claude", "--plugin-dir", str(inline_plugin)]
                }
            }
        )
        + "\n",
    )

    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE, encoding="utf-8")
    fake.chmod(0o755)

    env = os.environ.copy()
    for name in (
        "CLAUDE_CODE_PLUGIN_DIRS",
        "CLAUDE_CODE_ACCOUNT_UUID",
        "CLAUDE_CODE_ORGANIZATION_UUID",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_PLUGIN_CACHE_DIR",
    ):
        env.pop(name, None)
    env.update(
        HOME=str(home),
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        CODEX_HOME=str(empty_home),
        OPENCLAUDE_CONFIG_DIR=str(empty_home),
        HERMES_HOME=str(empty_home),
        QWEN_CONFIG_DIR=str(empty_home),
        QWEN_CLI_HOME=str(empty_home),
        QWEN_HOME=str(empty_home),
        DSH_HOME=str(empty_home),
        CURSOR_HOME=str(empty_home),
        GROK_HOME=str(empty_home),
        GEMINI_HOME=str(empty_home),
        XDG_CONFIG_HOME=str(empty_home),
        APPDATA=str(empty_home),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    missing: list[str] = []
    exit_code = None
    error = None
    passed = False
    evidence = Path(args.evidence_dir) / f"plugin-buckets-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    settings_path = claude_home / "settings.json"
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "initial")
        checks["synced and inline plugin skills are listed"] = (
            "poteto-mode (claude, global)" in screen
            and "design-critique (claude, global)" in screen
            and "qa (claude, global)" in screen
            and "project-skill (claude, project)" in screen
        )
        checks["another account's synced bucket is absent"] = "other-account" not in screen
        if not checks["synced and inline plugin skills are listed"]:
            missing.append("the synced or inline plugin skills did not show up")
        if not checks["another account's synced bucket is absent"]:
            missing.append("another account's synced bucket leaked into the list")
        (evidence / "screen-initial.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "initial")

        write_settings(settings_path, '{"enabledPlugins":{"pstack@synced":false}}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "synced off")
        checks["a disabled synced plugin is hidden"] = (
            "poteto-mode (claude, global)" not in screen
            and "design-critique (claude, global)" in screen
            and "qa (claude, global)" in screen
        )
        if not checks["a disabled synced plugin is hidden"]:
            missing.append("pstack@synced false did not hide the synced skill")
        (evidence / "screen-synced-off.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "synced off")

        write_settings(settings_path, '{"syncClaudeAiPlugins":false}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "sync off")
        checks["syncClaudeAiPlugins false hides every synced plugin"] = (
            "poteto-mode (claude, global)" not in screen
            and "design-critique (claude, global)" not in screen
            and "qa (claude, global)" in screen
        )
        if not checks["syncClaudeAiPlugins false hides every synced plugin"]:
            missing.append("syncClaudeAiPlugins false did not hide the synced plugins")
        (evidence / "screen-sync-off.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "sync off")

        write_settings(settings_path, '{"enabledPlugins":{"acme@inline":false}}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "inline off")
        checks["an inline plugin disabled by name is hidden"] = (
            "qa (claude, global)" not in screen
            and "design-critique (claude, global)" in screen
        )
        if not checks["an inline plugin disabled by name is hidden"]:
            missing.append("acme@inline false did not hide the inline plugin skill")
        (evidence / "screen-inline-off.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "inline off")

        passed = not missing
        if missing:
            error = f"missing checks: {missing}"
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if passed else b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "checks": checks,
            "missing": missing,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
