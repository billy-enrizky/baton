#!/usr/bin/env python3
"""Prove Claude enabledPlugins resolve across the settings layers in the TUI."""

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
        "result": "PLUGIN_SETTINGS_DONE",
        "session_id": "plugin-settings-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
'''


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


def write_settings(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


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

    root = Path(tempfile.mkdtemp(prefix="baton-plugin-settings-")).resolve()
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    plugin = root / "plugin-demo"
    bin_dir = root / "bin"
    empty_home = root / "empty"
    for path in (home, project, claude_home, bin_dir, empty_home):
        path.mkdir(parents=True, exist_ok=True)

    project_skill = project / ".claude" / "skills" / "local-skill" / "SKILL.md"
    project_skill.parent.mkdir(parents=True, exist_ok=True)
    project_skill.write_text("---\nname: local-skill\n---\nRun the local skill.\n", encoding="utf-8")
    plugin_skill = plugin / "skills" / "plugin-one" / "SKILL.md"
    plugin_skill.parent.mkdir(parents=True, exist_ok=True)
    plugin_skill.write_text("---\nname: plugin-one\n---\nRun the plugin skill.\n", encoding="utf-8")

    installed = claude_home / "plugins" / "installed_plugins.json"
    installed.parent.mkdir(parents=True, exist_ok=True)
    installed.write_text(
        json.dumps(
            {
                "version": 2,
                "plugins": {
                    "demo@market": [
                        {
                            "scope": "user",
                            "installPath": str(plugin),
                        }
                    ]
                },
            }
        )
        + "\n",
        encoding="utf-8",
    )

    project_settings = project / ".claude" / "settings.json"
    project_local = project / ".claude" / "settings.local.json"
    write_settings(project_settings, '{"enabledPlugins":{"demo@market":true}}\n')

    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE, encoding="utf-8")
    fake.chmod(0o755)

    env = os.environ.copy()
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
    evidence = Path(args.evidence_dir) / f"plugin-settings-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "project enable")
        checks["project settings enable the plugin"] = (
            "plugin-one (claude, global)" in screen
            and "local-skill (claude, project)" in screen
        )
        if not checks["project settings enable the plugin"]:
            missing.append("project settings did not list the enabled plugin skill")
        (evidence / "screen-project-enable.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "project enable")

        write_settings(project_local, '{"enabledPlugins":{"demo@market":false}}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "local disable")
        checks["local settings false hides the plugin"] = (
            "plugin-one (claude, global)" not in screen
            and "local-skill (claude, project)" in screen
        )
        if not checks["local settings false hides the plugin"]:
            missing.append("local false did not hide the plugin skill")
        (evidence / "screen-local-disable.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "local disable")

        write_settings(project_local, '{"enabledPlugins":{"demo@market":"extended"}}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "delete")
        checks["non-boolean plugin setting deletes the project value"] = (
            "plugin-one (claude, global)" not in screen
            and "local-skill (claude, project)" in screen
        )
        if not checks["non-boolean plugin setting deletes the project value"]:
            missing.append("a non-boolean plugin value did not delete the lower layer")
        (evidence / "screen-local-delete.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "delete")

        write_settings(project_local, '{"enabledPlugins":{"demo@market":true}}\n')
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "local enable")
        checks["local settings true re-enables the plugin"] = (
            "plugin-one (claude, global)" in screen
        )
        if not checks["local settings true re-enables the plugin"]:
            missing.append("local true did not re-enable the plugin skill")
        (evidence / "screen-local-enable.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "local enable")

        write_settings(
            claude_home / "settings.json",
            '{\n  // hand-edited Claude settings\n  "enabledPlugins": {\n    "demo@market": true,\n  },\n}\n',
        )
        write_settings(project_settings, '{"enabledPlugins":{"demo@market":false}}\n')
        project_local.unlink()
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "project false")
        checks["project false overrides commented config settings"] = (
            "plugin-one (claude, global)" not in screen
            and "local-skill (claude, project)" in screen
        )
        if not checks["project false overrides commented config settings"]:
            missing.append("project false did not hide a plugin enabled in commented config settings")
        (evidence / "screen-project-false.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "project false")

        write_settings(
            project_settings,
            '{"enabledPlugins":true,"skillOverrides":{"local-skill":"off"}}\n',
        )
        screen = open_skills(master, args.timeout, transcript, args.width, args.height, "malformed")
        checks["a malformed settings file is ignored as a whole"] = (
            "plugin-one (claude, global)" in screen
            and "local-skill (claude, project)" in screen
        )
        if not checks["a malformed settings file is ignored as a whole"]:
            missing.append("a non-object enabledPlugins file did not get ignored as a whole")
        (evidence / "screen-malformed-file.txt").write_text(screen + "\n", encoding="utf-8")
        close_skills(master, args.timeout, transcript, args.width, args.height, "malformed")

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
