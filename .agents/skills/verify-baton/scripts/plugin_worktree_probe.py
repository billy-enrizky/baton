#!/usr/bin/env python3
"""Prove Claude project plugin records match across linked worktrees in the TUI."""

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
        "result": "PLUGIN_WORKTREE_DONE",
        "session_id": "plugin-worktree-probe",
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


def write_json(path: Path, value: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def write_skill(plugin_root: Path, name: str) -> None:
    skill = plugin_root / "skills" / name
    skill.mkdir(parents=True, exist_ok=True)
    (skill / "SKILL.md").write_text(
        f"---\nname: {name}\n---\nRun {name}.\n",
        encoding="utf-8",
    )


def capture_picker(
    binary: Path,
    cwd: Path,
    env: dict[str, str],
    width: int,
    height: int,
    timeout: float,
    evidence: Path,
    label: str,
) -> tuple[str, str | None, int | None]:
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, width, height)
    transcript = bytearray()
    screen = ""
    error = None
    exit_code = None
    closed = False
    try:
        if not wait_for_screen(
            master, "Ask anything", timeout, transcript, width, height
        ):
            raise RuntimeError(f"the TUI did not show the composer for {label}")
        pump(master, 0.8, transcript)
        os.write(master, b"/skills\r")
        if not wait_for_screen(
            master, "Skills:", timeout, transcript, width, height
        ):
            raise RuntimeError(f"the skills picker did not open for {label}")
        pump(master, 0.3, transcript)
        screen = screen_text(transcript, width, height)
        os.write(master, b"\x1b")
        if not wait_for_absence(
            master, "Skills:", timeout, transcript, width, height
        ):
            raise RuntimeError(f"the skills picker did not close for {label}")
        closed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if closed else b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / f"screen-{label}.txt").write_text(screen + "\n", encoding="utf-8")
        (evidence / f"transcript-{label}.raw").write_bytes(bytes(transcript))
    return screen, error, exit_code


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

    root = Path(tempfile.mkdtemp(prefix="baton-plugin-worktree-")).resolve()
    home = root / "home"
    claude_home = root / "claude-home"
    empty_home = root / "empty-home"
    bin_dir = root / "bin"
    main = root / "main"
    worktree = root / "worktree"
    nested = worktree / "packages" / "app"
    unrelated = root / "unrelated"
    decoy = root / "decoy"
    decoy_backlink = root / "decoy-backlink"
    git_directory = main / ".git" / "worktrees" / "fixture"
    decoy_git_directory = main / ".git" / "worktrees" / "decoy"
    for path in (
        home,
        claude_home,
        empty_home,
        bin_dir,
        git_directory,
        nested,
        unrelated,
        decoy,
        decoy_backlink,
        decoy_git_directory,
    ):
        path.mkdir(parents=True, exist_ok=True)

    (worktree / ".git").write_text(
        f"gitdir: {git_directory}\n", encoding="utf-8"
    )
    (git_directory / "commondir").write_text("../..\n", encoding="utf-8")
    (git_directory / "gitdir").write_text(str(worktree / ".git"), encoding="utf-8")

    (decoy_backlink / ".git").write_text("gitdir: elsewhere\n", encoding="utf-8")
    (decoy / ".git").write_text(
        f"gitdir: {decoy_git_directory}\n", encoding="utf-8"
    )
    (decoy_git_directory / "commondir").write_text("../..\n", encoding="utf-8")
    (decoy_git_directory / "gitdir").write_text(
        str(decoy_backlink / ".git"), encoding="utf-8"
    )

    project_plugin = root / "plugin-project"
    local_plugin = root / "plugin-local"
    user_plugin = root / "plugin-user"
    write_skill(project_plugin, "project-only")
    write_skill(local_plugin, "local-scope")
    write_skill(user_plugin, "user-fallback")

    write_json(
        claude_home / "settings.json",
        {"enabledPlugins": {"demo@market": True, "local@market": True}},
    )
    write_json(
        claude_home / "plugins" / "installed_plugins.json",
        {
            "version": 2,
            "plugins": {
                "demo@market": [
                    {
                        "scope": "project",
                        "projectPath": str(main),
                        "installPath": str(project_plugin),
                    },
                    {"scope": "user", "installPath": str(user_plugin)},
                ],
                "local@market": [
                    {
                        "scope": "local",
                        "projectPath": str(main),
                        "installPath": str(local_plugin),
                    }
                ],
            },
        },
    )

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

    evidence = Path(args.evidence_dir) / f"plugin-worktree-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)

    scenario_errors: dict[str, str] = {}
    screens: dict[str, str] = {}
    exit_codes: dict[str, int | None] = {}
    scenario_cwds = {
        "worktree": worktree,
        "nested": nested,
        "unrelated": unrelated,
        "decoy": decoy,
    }
    alias = None
    if os.name == "posix":
        alias = root / "worktree-alias"
        alias.symlink_to(worktree, target_is_directory=True)
        scenario_cwds["symlink"] = alias

    try:
        for label, cwd in scenario_cwds.items():
            screen, error, exit_code = capture_picker(
                binary,
                cwd,
                env,
                args.width,
                args.height,
                args.timeout,
                evidence,
                label,
            )
            screens[label] = screen
            exit_codes[label] = exit_code
            if error is not None:
                scenario_errors[label] = error

        worktree_screen = screens.get("worktree", "")
        nested_screen = screens.get("nested", "")
        unrelated_screen = screens.get("unrelated", "")
        decoy_screen = screens.get("decoy", "")
        symlink_screen = screens.get("symlink", "")
        has_project = "project-only (claude, global)" in worktree_screen
        has_local = "local-scope (claude, global)" in worktree_screen
        has_user = "user-fallback (claude, global)" in worktree_screen

        checks: dict[str, bool] = {
            "linked worktree selects the project plugin": has_project,
            "linked worktree matches local scope records": has_local,
            "linked worktree does not fall back to the user record": not has_user,
            "nested worktree directory uses the common repository": (
                "project-only (claude, global)" in nested_screen
                and "local-scope (claude, global)" in nested_screen
                and "user-fallback (claude, global)" not in nested_screen
            ),
            "unrelated workspace sees only the user plugin": (
                "user-fallback (claude, global)" in unrelated_screen
                and "project-only (claude, global)" not in unrelated_screen
                and "local-scope (claude, global)" not in unrelated_screen
            ),
            "broken worktree backlink stays out of the main repository": (
                "user-fallback (claude, global)" in decoy_screen
                and "project-only (claude, global)" not in decoy_screen
                and "local-scope (claude, global)" not in decoy_screen
            ),
        }
        if alias is not None:
            checks["symlinked worktree cwd uses the common repository"] = (
                "project-only (claude, global)" in symlink_screen
                and "local-scope (claude, global)" in symlink_screen
                and "user-fallback (claude, global)" not in symlink_screen
            )

        missing = [name for name, ok in checks.items() if not ok]
        failed_exits = {
            label: code for label, code in exit_codes.items() if code != 0
        }
        passed = not missing and not scenario_errors and not failed_exits
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": checks,
            "missing": missing,
            "scenario_errors": scenario_errors,
            "exit_codes": exit_codes,
            "evidence": str(evidence),
        }
    except Exception as caught:  # noqa: BLE001
        passed = False
        summary = {
            "passed": False,
            "binary": binary_identity(binary),
            "error": str(caught),
            "evidence": str(evidence),
        }
    finally:
        (evidence / "summary.json").write_text(
            json.dumps(summary, indent=2) + "\n", encoding="utf-8"
        )
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
