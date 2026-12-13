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
from tui_probe import Screen, binary_identity, pump, read_available, set_size, unique_suffix, wait_for

COMMANDS = [
    ("/help", ["Type what you want to do"]),
    ("/archive", ["send a message before archiving this thread"]),
    ("/unarchive", ["send a message before unarchiving this thread"]),
    ("/snooze", ["send a message before snoozing this thread"]),
    ("/changes", ["no diff recorded yet"]),
    ("/limits", ["no rate-limit data"]),
    # The unit test `help_all_lists_every_command` proves every registered
    # command is in the help text; this screen checks that a recently added
    # command reaches the rendered surface, which clips on a short terminal.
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
    ("/grep zzz", ['grep: no matches for "zzz"']),
    ("/skills", ["skills ", "claude-demo", "codex-demo", "i install", "u update"]),
    # These commands only read the empty store, so they run before any
    # command that can persist the draft row or change the harness.
    ("/btw", ["nothing to side-chat yet; send a message first"]),
    ("/merge-back", ["not a side chat; /btw opens one"]),
    ("/threads", ["no threads in this directory"]),
    ("/projects", ["no projects yet"]),
    ("/pane", ["open another thread to fill the second pane"]),
    ("/pin", ["no threads in this directory"]),
    ("/open", ["no threads"]),
    ("/switch", ["a add", "s registry", "antigravity"]),
    ("/model", ["model | choose harness", "enter next", "esc cancel"]),
    ("/effort", ["reasoning effort", "xhigh", "max"]),
    ("/mode", ["permission mode", "acceptEdits", "plan"]),
    ("/auth", ["billing mode", "1/12", "esc"]),
    ("/auth codex", ["codex billing", "subscription", "api"]),
    ("/login", ["sign in |", "antigravity", "enter"]),
    ("/roles", ["roles (4)", "orchestrator", "reviewer"]),
    ("/settings", ["settings |", "default session mode", "enter"]),
    ("/keymap", ["keymap |", "expand or collapse long diffs", "enter rebind"]),
    ("/mcp", ["MCP servers", "add server", "toggle a server", "sync to all harnesses"]),
    ("/memory", ["Memory |", "Auto-memory"]),
    ("/inbox", ["inbox empty"]),
    ("/questions", ["no open worker questions"]),
    ("/term /bin/echo sweep-term", ["terminal | exited 0", "sweep-term"]),
    ("/runs", ["no active orchestration runs"]),
    ("/checkpoints", ["no checkpoints yet"]),
    ("/review", ["no turn diff yet"]),
    ("/diff", ["no checkpoints yet"]),
    ("/rewind", ["nothing to rewind to yet"]),
    ("/retry", ["retry: no failed or unverified turns"]),
    ("/goal", ["goal | current:", "Pause goal", "Clear goal"]),
    ("/multi", ["multi | space pick", "worktrees off"]),
    ("/orchestrate", ["orchestrate | current:", "Plan-only goal", "Recent runs"]),
    ("/orchestrate off", ["single harness mode"]),
    ("/orchestrate on", ["orchestrate mode"]),
    (
        "/git",
        [
            "Git | whole repository",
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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    home = tempfile.mkdtemp(prefix="baton-sweep-home-")
    workdir = tempfile.mkdtemp(prefix="baton-sweep-cwd-")
    claude_config = Path(home) / "claude-config"
    codex_config = Path(home) / "codex-config"
    for root, name in ((claude_config, "claude-demo"), (codex_config, "codex-demo")):
        skill = root / "skills" / name
        skill.mkdir(parents=True)
        (skill / "SKILL.md").write_text(f"---\nname: {name}\n---\n")
    (Path(home) / "config.json").write_text(
        json.dumps({"defaultProvider": "claude"}) + "\n"
    )
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=workdir, check=True)
    (Path(workdir) / "README.md").write_text("# sweep\n")
    subprocess.run(
        ["git", "config", "user.email", "sweep@example.com"], cwd=workdir, check=True
    )
    subprocess.run(["git", "config", "user.name", "sweep"], cwd=workdir, check=True)
    subprocess.run(
        ["git", "config", "commit.gpgsign", "false"], cwd=workdir, check=True
    )
    subprocess.run(["git", "add", "."], cwd=workdir, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=workdir, check=True)

    evidence = Path(args.evidence_dir) / f"slash-sweep-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = home
        env["TERM"] = "xterm-256color"
        env["CLAUDE_CONFIG_DIR"] = str(claude_config)
        env["CODEX_HOME"] = str(codex_config)
        env["BATON_CLIPBOARD_COMMAND"] = "cat"
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(str(binary), [str(binary)], env)

    transcript = bytearray()
    missing: list[str] = []
    forbidden: list[str] = []
    exit_code = None
    try:
        set_size(master, args.width, args.height)
        if not wait_for(master, "Ask anything", args.timeout, transcript):
            raise RuntimeError("TUI did not show its composer")
        pump(master, 3.0, transcript)
        for index, (command, required) in enumerate(COMMANDS):
            # The after-a-space rule is owned by the Rust test
            # `every_slash_command_answers_after_a_space`: it checks every
            # registered command against its suggestions and usage line
            # without the state leakage of one long PTY session. This sweep
            # proves the rendered surface after Enter.
            os.write(master, command.encode())
            pump(master, 0.6, transcript)
            os.write(master, b"\r")
            # Provider, picker, and store work can queue behind a burst on a
            # loaded host; match the startup timeout instead of a tight 5 s.
            deadline = time.time() + args.timeout
            while time.time() < deadline:
                data = read_available(master)
                if data:
                    transcript.extend(data)
                screen = screen_text(transcript, args.width, args.height)
                if all(value in screen for value in required):
                    break
                time.sleep(0.05)
            pump(master, 0.2, transcript)
            screen = screen_text(transcript, args.width, args.height)
            normalized = " ".join(screen.split())
            name = re.sub(r"[^A-Za-z0-9_.-]+", "_", command.strip("/")).strip("_") or "root"
            (evidence / f"{index:02d}-{name}.txt").write_text(screen + "\n")
            for value in required:
                if " ".join(value.split()) not in normalized:
                    missing.append(f"{command}: {value}")
            for value in FORBIDDEN:
                if value in screen:
                    forbidden.append(f"{command}: {value}")
            # A picker paints exactly one cursor. Two means every row claims
            # to be selected, which is the defect the model probe found once.
            if screen.count("❯") > 1:
                forbidden.append(f"{command}: more than one picker cursor")
            if command == "/model":
                # The first screen picks the harness; Enter opens that
                # harness's model list. Every harness must offer its catalog,
                # not just the harness the thread currently uses.
                for position, (harness, first_model) in enumerate(MODEL_HARNESSES):
                    if position > 0:
                        os.write(master, b"\x1b")
                        pump(master, 0.3, transcript)
                        os.write(master, b"/model\r")
                        pump(master, 0.8, transcript)
                        for _ in range(position):
                            os.write(master, b"\x1b[B")
                            pump(master, 0.15, transcript)
                    os.write(master, b"\r")
                    pump(master, 1.2, transcript)
                    model_screen = screen_text(transcript, args.width, args.height)
                    normalized_models = " ".join(model_screen.split())
                    for value in ["models |", "enter", first_model]:
                        if value not in normalized_models:
                            missing.append(f"{command} {harness} models: {value}")
                    if model_screen.count("❯") != 1:
                        missing.append(f"{command} {harness} model list paints one cursor")
                    (evidence / f"{index:02d}b-model-{harness}.txt").write_text(
                        model_screen + "\n"
                    )
            if command == "/exit":
                break
            if command.startswith("/term"):
                # Esc belongs to the child here, so close the pane the way a
                # user does.
                os.write(master, b"\x07")
            else:
                os.write(master, b"\x1b")
            pump(master, 0.4, transcript)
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
        "missing": missing,
        "forbidden": forbidden,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
