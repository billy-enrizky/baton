#!/usr/bin/env python3
"""Run every slash command in an isolated TUI and assert its stable surface."""

import argparse
import json
import os
import pty
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import (
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
    wait_for,
)

COMMANDS = [
    ("/help", ["Type what you want to do"]),
    ("/archive", ["send a message before archiving this thread"]),
    ("/unarchive", ["send a message before unarchiving this thread"]),
    ("/delete", ["send a message before deleting this thread"]),
    ("/snooze", ["send a message before snoozing this thread"]),
    ("/changes", ["no diff recorded yet"]),
    ("/limits", ["no rate-limit data"]),
    ("/redeem", ["Usage limit resets"]),
    ("/doctor", ["providers:", "updates:"]),
    # The unit test `help_shows_common_paths_before_the_full_list` proves every
    # registered command is in the help text; this screen checks that a recently
    # added command reaches the rendered surface, which clips on a short terminal.
    ("/help all", ["/term"]),
    ("/status", ["thread:", "permissions:", "adapters:"]),
    ("/usage", ["usage |", "This thread", "All threads"]),
    ("/plan", ["no plan available"]),
    ("/context", ["context:"]),
    ("/turns", ["no turn records yet"]),
    ("/queue", ["queue: empty"]),
    ("/activity", ["no turns yet"]),
    ("/commands", ["no tool calls recorded yet"]),
    ("/agents", ["no subagent tool calls in this thread"]),
    ("/find zzz", ["no matches for"]),
    ("/files", ["files |"]),
    ("/links", ["links | enter open"]),
    ("/grep zzz", ['grep: no matches for "zzz"']),
    ("/skills demo", ["Skills", "claude-demo", "codex-demo", "type to filter", "esc clear"]),
    # These commands only read the empty store, so they run before any
    # command that can persist the draft row or change the harness.
    ("/btw", ["nothing to side-chat yet; send a message first"]),
    ("/merge-back", ["not a side chat; /btw opens one"]),
    ("/threads", ["no threads in this directory"]),
    ("/projects", ["no projects yet"]),
    ("/pane", ["open another thread to fill the second pane"]),
    ("/pin", ["no threads in this directory"]),
    ("/open", ["no threads"]),
    # These open a surface that needs state (a profile, a worktree, a schedule,
    # a worker run) or refuse without an argument, and the sweep closes each
    # with the Esc it already sends after every command.
    ("/file zzz", ["file attachments are supported on a Codex, Claude, or OpenCode 2 single-harness thread"]),
    ("/image zzz", ["image attachments are supported on a Codex, Claude, Grok, Cursor, OpenCode, Antigravity, or configured ACP"]),
    ("/logout", ["Sign out: choose a harness", "isolated profile, removes the isolated sign-in"]),
    ("/move", ["use /move <path>"]),
    ("/preview", ["select a file, then press ctrl+p to preview"]),
    ("/profile", ["Profile: choose a harness", "codex default"]),
    ("/remote", ["use /remote <pairing url>"]),
    ("/role", ["use /role orchestrator|planner|implementor|reviewer|off"]),
    ("/schedule", ["no schedules | add one with baton schedule add"]),
    ("/sessions", ["Sessions:", "directory:", "status:", "esc close"]),
    ("/resume", ["Sessions:", "directory:", "status:", "esc close"]),
    ("/snippets", ["Snippets: 0", "no snippets yet", "a add, esc close"]),
    ("/tab", ["usage: /tab close|move left|right"]),
    ("/workers", ["no orchestration workers; start /orchestrate first"]),
    ("/worktrees", ["worktrees |", "no managed worktrees for this project", "esc"]),
    ("/switch", ["Switch harness", "a add", "s registry", "antigravity"]),
    ("/model", ["Model: choose a harness", "enter next, esc cancel"]),
    ("/effort", ["reasoning effort", "xhigh", "max"]),
    ("/mode", ["permission mode", "acceptEdits", "plan"]),
    ("/auth", ["Billing mode: 1/12", "esc"]),
    ("/auth codex", ["Billing: codex", "subscription", "api"]),
    ("/login", ["Sign in: choose a harness", "antigravity", "enter run"]),
    ("/roles", ["Roles: 4", "orchestrator", "reviewer"]),
    ("/settings", ["Settings: global and", "default session mode", "enter"]),
    ("/theme", ["Settings: global and", "theme: auto", "enter apply"]),
    ("/theme light", ["theme set to light"]),
    ("/keymap", ["Keymap:", "expand or collapse long diffs  ctrl+t", "enter rebind, esc close"]),
    ("/mcp", ["MCP servers", "add server", "toggle a server", "sync to all harnesses"]),
    ("/memory", ["Memory:", "Auto-memory"]),
    ("/inbox", ["inbox empty"]),
    ("/questions", ["no open worker questions"]),
    ("/trust", ["no pending trust requests"]),
    ("/term /bin/echo sweep-term", ["terminal | exited 0", "sweep-term"]),
    ("/runs", ["no active orchestration runs"]),
    ("/checkpoints", ["no checkpoints yet"]),
    ("/review", ["no turn diff yet"]),
    ("/diff", ["no checkpoints yet"]),
    ("/rewind", ["nothing to rewind to yet"]),
    ("/retry", ["retry: no failed or unverified turns"]),
    ("/goal", ["goal | current:", "Pause goal", "Clear goal"]),
    ("/multi", ["Multi harness", "worktrees off"]),
    ("/orchestrate", ["orchestrate | current:", "Plan-only goal", "Recent runs"]),
    ("/orchestrate off", ["single harness mode"]),
    ("/orchestrate on", ["orchestrate mode"]),
    (
        "/git",
        [
            "Git: whole repository",
            "Commit all changes",
            "Push current branch",
            "Checks",
            "Open pull request",
            "Review pull request",
            "Merge pull request",
        ],
    ),
    ("/git review", ["Review |", "Approve", "Request changes", "Comment"]),
    ("/git merge", ["Merge |", "Squash", "Merge", "Rebase"]),
    # `/compact` opens a picker. On a fresh Claude thread the native path is
    # unavailable, so Enter leaves the picker with the reason instead of
    # running the stored summary.
    ("/compact", ["Native Claude compaction", "Baton stored summary", "native unavailable"]),
    ("/voice /nonexistent-baton-voice.wav", ["cannot read /nonexistent-baton-voice.wav"]),
    ("/init", ["created"]),
    ("/export", ["nothing to export"]),
    ("/copy", ["no assistant replies to copy yet"]),
    ("/clear", []),
    ("/new", ["new thread, unsaved until you send a message"]),
    ("/fork", ["nothing to fork yet"]),
    ("/worktree", ["source checkout has uncommitted changes"]),
    ("/task", ["task: no origin remote", "/task <issue-number>"]),
    ("/rename Sweep title", ["renamed to Sweep title", "   Sweep title"]),
    ("/exit", []),
]


# The switch picker offers these harnesses in this order. Enter opens the
# model list for the highlighted harness, and Esc closes without applying.
MODEL_HARNESSES = [
    ("claude", "claude-opus-5-5"),
    ("codex", "gpt-6.3-astra"),
    ("cursor", "composer-2.5"),
    ("grok", "grok-build"),
    ("opencode", "anthropic/claude-sonnet-4-5"),
    ("antigravity", "gemini-4-neon"),
]

# Registered commands that a line item cannot exercise, with the reason. The
# coverage check fails when a registry command is in neither this table nor
# COMMANDS, so a new command cannot be added silently.
UNSWEPT = {
    "/quit": "every fresh run ends by typing /quit, and /exit covers the alias",
    "/import": "imports host sessions and harness state; a_bulk_import_stores_each_recent_session_once and a_local_import_event_names_sessions_mcp_skills_and_settings cover the pass",
}


def registry_commands() -> list[str]:
    source = Path(__file__).resolve().parents[4] / "src" / "tui" / "mod.rs"
    text = source.read_text()
    start = text.index("const SLASH_COMMANDS")
    block = text[start : text.index("\n];", start)]
    return re.findall(r'\(\s*"(/[a-z-]+)"', block)


def sweep_tokens() -> set[str]:
    return {command.split()[0] for command, _ in COMMANDS}


def uncovered_registry_commands() -> list[str]:
    covered = sweep_tokens() | set(UNSWEPT)
    return [command for command in registry_commands() if command not in covered]


FORBIDDEN = [
    "thread 'main' panicked",
    "panicked at",
    "unknown command",
    "unknown /git action",
    "cannot fork: thread not found",
]


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def prepare_state(home: Path, workdir: Path, dirty: bool = False) -> None:
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    for root, name in (
        (home / "claude-config", "claude-demo"),
        (home / "codex-config", "codex-demo"),
    ):
        skill = root / "skills" / name
        skill.mkdir(parents=True)
        (skill / "SKILL.md").write_text(f"---\nname: {name}\n---\n")
    # The TUI auto-imports local harness state at startup. A stub OpenCode
    # binary keeps a developer's real sessions out of the sweep, so commands
    # that read the store see only this run's rows on every machine.
    stub = home / "fake-opencode"
    stub.write_text("#!/bin/sh\nprintf '[]\\n'\n")
    stub.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "claude"}) + "\n"
    )
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True)
    (workdir / "README.md").write_text("# sweep\n")
    subprocess.run(
        ["git", "config", "user.email", "sweep@example.com"], cwd=workdir, check=True
    )
    subprocess.run(["git", "config", "user.name", "sweep"], cwd=workdir, check=True)
    subprocess.run(
        ["git", "config", "commit.gpgsign", "false"], cwd=workdir, check=True
    )
    subprocess.run(["git", "add", "."], cwd=workdir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=workdir, check=True)
    if dirty:
        # `/worktree` refuses a clean source checkout. A fresh sweep needs the
        # same untracked state that the single-session sweep reaches after
        # `/init` writes its memory file.
        (workdir / "dirty.txt").write_text("dirty\n")


def spawn_tui(
    binary: Path,
    home: Path,
    workdir: Path,
    width: int,
    height: int,
    timeout: float,
    settle: float,
) -> tuple[int, int, bytearray]:
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["CLAUDE_CONFIG_DIR"] = str(home / "claude-config")
        env["CODEX_HOME"] = str(home / "codex-config")
        env["XDG_CONFIG_HOME"] = str(home / "xdg-config")
        env["XDG_DATA_HOME"] = str(home / "xdg-data")
        env["CURSOR_HOME"] = str(home / "cursor-config")
        env["GROK_HOME"] = str(home / "grok-config")
        env["GEMINI_HOME"] = str(home / "gemini-config")
        env["BATON_OPENCODE_BIN"] = str(home / "fake-opencode")
        env["BATON_CLIPBOARD_COMMAND"] = "cat"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, width, height)
    transcript = bytearray()
    if not wait_for(master, "Ask anything", timeout, transcript):
        os.close(master)
        try:
            reap(pid, 1)
        except Exception:
            pass
        raise RuntimeError("TUI did not show its composer")
    pump(master, settle, transcript)
    return pid, master, transcript


def run_one_command(
    master: int,
    transcript: bytearray,
    command: str,
    required: list[str],
    width: int,
    height: int,
    timeout: float,
) -> str:
    os.write(master, command.encode())
    pump(master, 0.6, transcript)
    os.write(master, b"\r")
    # Provider, picker, and store work can queue behind a burst on a loaded
    # host; match the startup timeout instead of a tight 5 s.
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        screen = screen_text(transcript, width, height)
        if all(value in screen for value in required):
            break
        time.sleep(0.05)
    pump(master, 0.2, transcript)
    return screen_text(transcript, width, height)


def run_model_harness_checks(
    master: int,
    transcript: bytearray,
    width: int,
    height: int,
    evidence: Path,
    index: int,
    command: str,
    missing: list[str],
) -> None:
    # The first screen picks the harness; Enter opens that harness's model
    # list. Every harness must offer its catalog, not just the current one.
    for position, (harness, first_model) in enumerate(MODEL_HARNESSES):
        if position > 0:
            os.write(master, b"\x1b")
            pump(master, 0.3, transcript)
            os.write(master, b"/model\r")
            # The view-transition guard discards the same key for one second.
            # Wait it out before the Enter that opens the first harness's list.
            pump(master, 1.2, transcript)
            for _ in range(position):
                os.write(master, b"\x1b[B")
                pump(master, 0.15, transcript)
        if position == 0:
            # The main sweep may have pressed Enter less than a second ago;
            # wait out the view-transition guard before confirming the first
            # harness row.
            pump(master, 1.2, transcript)
        os.write(master, b"\r")
        pump(master, 1.2, transcript)
        model_screen = screen_text(transcript, width, height)
        normalized_models = " ".join(model_screen.split())
        for value in ["Model:", "enter", first_model]:
            if value not in normalized_models:
                missing.append(f"{command} {harness} models: {value}")
        if model_screen.count("❯") != 1:
            missing.append(f"{command} {harness} model list paints one cursor")
        (evidence / f"{index:02d}b-model-{harness}.txt").write_text(
            model_screen + "\n"
        )


def run_fresh(
    binary: Path,
    args: argparse.Namespace,
    evidence: Path,
    missing: list[str],
    forbidden: list[str],
) -> int:
    exit_code = 0
    selected = [
        (index, command, required)
        for index, (command, required) in enumerate(COMMANDS)
        if args.only in command
        and (args.of == 1 or index % args.of == args.shard)
    ]
    for index, command, required in selected:
        root = Path(tempfile.mkdtemp(prefix="baton-sweep-fresh-"))
        home = root / "home"
        workdir = root / "repo"
        pid = None
        master = None
        transcript = bytearray()
        try:
            prepare_state(home, workdir, dirty=True)
            pid, master, transcript = spawn_tui(
                binary,
                home,
                workdir,
                args.width,
                args.height,
                args.timeout,
                settle=1.0,
            )
            screen = run_one_command(
                master,
                transcript,
                command,
                required,
                args.width,
                args.height,
                args.timeout,
            )
            name = re.sub(r"[^A-Za-z0-9_.-]+", "_", command.strip("/")).strip("_") or "root"
            (evidence / f"{index:02d}-{name}.txt").write_text(screen + "\n")
            normalized = " ".join(screen.split())
            for value in required:
                if " ".join(value.split()) not in normalized:
                    missing.append(f"{command}: {value}")
            for value in FORBIDDEN:
                if value in screen:
                    forbidden.append(f"{command}: {value}")
            # A picker paints exactly one cursor. Two means every row claims
            # to be selected, which the model probe found once.
            if screen.count("❯") > 1:
                forbidden.append(f"{command}: more than one picker cursor")
            if command == "/model":
                run_model_harness_checks(
                    master,
                    transcript,
                    args.width,
                    args.height,
                    evidence,
                    index,
                    command,
                    missing,
                )
            if command != "/exit":
                if command.startswith("/term"):
                    # Esc belongs to the child here, so close the pane the way
                    # a user does, then return focus to the composer. The pane
                    # kill can block the event loop while it reaps the child.
                    os.write(master, b"\x07")
                    pump(master, 1.5, transcript)
                    (evidence / f"{index:02d}c-term-closed.txt").write_text(
                        screen_text(transcript, args.width, args.height) + "\n"
                    )
                    os.write(master, b"\x1b")
                    pump(master, 0.3, transcript)
                else:
                    os.write(master, b"\x1b")
                    pump(master, 0.2, transcript)
                    if command.startswith("/skills"):
                        # A filtered picker clears its filter on the first Esc
                        # and stays open. The view-transition guard drops the
                        # same key inside one second, so wait before closing it.
                        pump(master, 1.2, transcript)
                        os.write(master, b"\x1b")
                        pump(master, 0.2, transcript)
                os.write(master, b"/quit\r")
                pump(master, 1.0, transcript)
                if command.startswith("/term"):
                    (evidence / f"{index:02d}d-term-quit.txt").write_text(
                        screen_text(transcript, args.width, args.height) + "\n"
                    )
            code = reap(pid, 5)
            if code != 0:
                missing.append(f"{command}: exit code {code}")
                exit_code = code
        except Exception as error:  # noqa: BLE001
            missing.append(f"{command}: sweep error: {error}")
            exit_code = 1
            if pid is not None:
                try:
                    reap(pid, 1)
                except Exception:
                    pass
        finally:
            if master is not None:
                try:
                    os.close(master)
                except OSError:
                    pass
            shutil.rmtree(root, ignore_errors=True)
    return exit_code


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument(
        "--fresh",
        action="store_true",
        help="start a fresh TUI and a fresh store for every command",
    )
    parser.add_argument(
        "--only",
        default="",
        help="run only commands whose text contains this value",
    )
    parser.add_argument(
        "--shard",
        type=int,
        default=0,
        help="zero-based shard index over the selected command list",
    )
    parser.add_argument(
        "--of",
        type=int,
        default=1,
        help="number of shards to split the selected command list into",
    )
    args = parser.parse_args()

    uncovered = uncovered_registry_commands()
    if uncovered:
        print(
            "registered commands missing from the sweep or UNSWEPT: "
            + ", ".join(uncovered),
            file=sys.stderr,
        )
        return 2

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    evidence = Path(args.evidence_dir) / f"slash-sweep-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    missing: list[str] = []
    forbidden: list[str] = []
    if args.only and not args.fresh:
        print("--only requires --fresh", file=sys.stderr)
        return 2
    if args.of < 1 or args.shard < 0 or args.shard >= args.of:
        print("--shard must satisfy 0 <= shard < --of", file=sys.stderr)
        return 2
    selected_count = sum(
        1
        for index, (command, _) in enumerate(COMMANDS)
        if args.only in command and (args.of == 1 or index % args.of == args.shard)
    )
    if selected_count == 0:
        print(f"no command contains {args.only!r}", file=sys.stderr)
        return 2
    exit_code = None

    if args.fresh:
        exit_code = run_fresh(binary, args, evidence, missing, forbidden)
    else:
        home = Path(tempfile.mkdtemp(prefix="baton-sweep-home-"))
        workdir = Path(tempfile.mkdtemp(prefix="baton-sweep-cwd-"))
        prepare_state(home, workdir)
        pid, master, transcript = spawn_tui(
            binary,
            home,
            workdir,
            args.width,
            args.height,
            args.timeout,
            settle=3.0,
        )
        try:
            saw_exit = False
            for index, (command, required) in enumerate(COMMANDS):
                if args.of != 1 and index % args.of != args.shard:
                    continue
                saw_exit = saw_exit or command == "/exit"
                # The after-a-space rule is owned by the Rust test
                # `every_slash_command_answers_after_a_space`: it checks every
                # registered command against its suggestions and usage line
                # without the state leakage of one long PTY session. This sweep
                # proves the rendered surface after Enter.
                screen = run_one_command(
                    master,
                    transcript,
                    command,
                    required,
                    args.width,
                    args.height,
                    args.timeout,
                )
                name = re.sub(r"[^A-Za-z0-9_.-]+", "_", command.strip("/")).strip("_") or "root"
                (evidence / f"{index:02d}-{name}.txt").write_text(screen + "\n")
                normalized = " ".join(screen.split())
                for value in required:
                    if " ".join(value.split()) not in normalized:
                        missing.append(f"{command}: {value}")
                for value in FORBIDDEN:
                    if value in screen:
                        forbidden.append(f"{command}: {value}")
                # A picker paints exactly one cursor. Two means every row
                # claims to be selected, which is the defect the model probe
                # found once.
                if screen.count("❯") > 1:
                    forbidden.append(f"{command}: more than one picker cursor")
                if command == "/model":
                    run_model_harness_checks(
                        master,
                        transcript,
                        args.width,
                        args.height,
                        evidence,
                        index,
                        command,
                        missing,
                    )
                if command == "/exit":
                    break
                if command.startswith("/term"):
                    # Esc belongs to the child here, so close the pane the way
                    # a user does.
                    os.write(master, b"\x07")
                else:
                    os.write(master, b"\x1b")
                    if command.startswith("/skills"):
                        # A filtered picker clears its filter on the first Esc
                        # and stays open. The view-transition guard drops the
                        # same key inside one second, so wait before closing it.
                        pump(master, 1.2, transcript)
                        os.write(master, b"\x1b")
                pump(master, 0.4, transcript)
            if saw_exit:
                pump(master, 1.0, transcript)
                deadline = time.time() + 3.0
                waited = 0
                status = 0
                while time.time() < deadline:
                    waited, status = os.waitpid(pid, os.WNOHANG)
                    if waited:
                        break
                    time.sleep(0.1)
                if not waited:
                    missing.append("/exit: TUI did not exit")
                else:
                    exit_code = os.waitstatus_to_exitcode(status)
            else:
                # This shard did not include /exit, so close the session the way
                # a user does. Waiting for an exit here reported a false /exit
                # failure on every shard without that command.
                try:
                    os.write(master, b"\x03")
                    pump(master, 0.3, transcript)
                    os.write(master, b"\x03")
                except OSError:
                    pass
                reap(pid, 5)
                exit_code = 0
        except Exception as error:  # noqa: BLE001
            missing.append(f"sweep error: {error}")
        finally:
            try:
                os.close(master)
            except OSError:
                pass
            shutil.rmtree(home, ignore_errors=True)
            shutil.rmtree(workdir, ignore_errors=True)

    summary = {
        "passed": not missing and not forbidden and exit_code == 0,
        "binary": binary_identity(binary),
        "commands": len(COMMANDS),
        "registry_commands": len(registry_commands()),
        "unswept": UNSWEPT,
        "selected": selected_count,
        "fresh": args.fresh,
        "missing": missing,
        "forbidden": forbidden,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
