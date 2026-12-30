#!/usr/bin/env python3
"""Prove a completed Claude turn offers its predicted next prompt in the composer."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

log = os.environ.get("BATON_PROBE_ARGV_LOG")
if log:
    with open(log, "a") as handle:
        handle.write(json.dumps(sys.argv[1:]) + "\n")

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    send({
        "type": "assistant",
        "session_id": "suggest-claude",
        "message": {"content": [{"type": "text", "text": "SUGGEST_DONE"}]},
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": "SUGGEST_DONE",
        "session_id": "suggest-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
    if "--prompt-suggestions" in sys.argv:
        time.sleep(0.3)
        send({
            "type": "prompt_suggestion",
            "suggestion": "add tests for subtract",
            "session_id": "suggest-claude",
        })
    break

# Hold stdin open until the adapter closes it, the way the CLI does.
for _line in sys.stdin:
    pass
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


def wait_for_screen_gone(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle not in screen_text(transcript, width, height):
            return True
    return False


def start_tui(binary, env, project, width, height):
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, width, height)
    return pid, master


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-prompt-suggestion-"))
    checks: list[tuple[str, bool]] = []
    evidence = Path(args.evidence_dir) / f"prompt-suggestion-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)

    # Leg 1: promptSuggestions on.
    home = root / "home"
    project = root / "project"
    claude_dir = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_dir, bin_dir):
        path.mkdir()
    (home / "config.json").write_text(json.dumps({"promptSuggestions": True}))
    claude = bin_dir / "claude"
    claude.write_text(FAKE_CLAUDE)
    claude.chmod(0o755)
    argv_log = root / "argv.jsonl"
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_dir),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_PROBE_ARGV_LOG=str(argv_log),
    )
    width, height = args.width, args.height
    transcript = bytearray()
    pid, master = start_tui(binary, env, project, width, height)
    try:
        checks.append(
            ("composer", wait_for_screen(master, "Ask anything", 20, transcript, width, height))
        )
        os.write(master, b"add subtract()\r")
        checks.append(
            (
                "reply arrives",
                wait_for_screen(master, "SUGGEST_DONE", 20, transcript, width, height),
            )
        )
        checks.append(
            (
                "suggestion shows in the empty composer",
                wait_for_screen(
                    master, "add tests for subtract", 20, transcript, width, height
                ),
            )
        )
        screen = screen_text(transcript, width, height)
        compact = "".join(screen.split())
        checks.append(
            (
                "hint names tab and esc",
                "tabacceptsthesuggestedprompt" in compact
                and "escdismissesit" in compact,
            )
        )
        (evidence / "screen-suggestion.txt").write_text(screen + "\n")

        os.write(master, b"\t")
        checks.append(
            (
                "tab accepts into the draft",
                wait_for_screen_gone(
                    master, "tab accepts the suggested prompt", 10, transcript, width, height
                ),
            )
        )
        screen = screen_text(transcript, width, height)
        compact = "".join(screen.split())
        checks.append(("accepted text stays in the composer", "addtestsforsubtract" in compact))

        os.write(master, b"\x1b")
        checks.append(
            (
                "escape clears the accepted draft and offers the suggestion again",
                wait_for_screen(
                    master, "tab accepts the suggested prompt", 10, transcript, width, height
                ),
            )
        )
        screen = screen_text(transcript, width, height)
        compact = "".join(screen.split())
        checks.append(
            (
                "the cleared draft shows the suggestion again",
                "addtestsforsubtract" in compact and "Askanything" not in compact,
            )
        )
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape dismisses the suggestion",
                wait_for_screen_gone(
                    master, "tab accepts the suggested prompt", 10, transcript, width, height
                ),
            )
        )
        screen = screen_text(transcript, width, height)
        checks.append(
            (
                "dismissed suggestion leaves the placeholder",
                "Ask anything" in screen
                and "suggestion dismissed" in screen
                and "add tests for subtract" not in screen,
            )
        )

        # A second turn clears the old offer and shows a fresh suggestion.
        os.write(master, b"add subtract()\r")
        checks.append(
            (
                "second turn clears the old suggestion",
                wait_for_screen_gone(
                    master, "add tests for subtract", 10, transcript, width, height
                ),
            )
        )
        checks.append(
            (
                "second suggestion shows",
                wait_for_screen(
                    master, "add tests for subtract", 20, transcript, width, height
                ),
            )
        )
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape dismisses the second suggestion",
                wait_for_screen_gone(
                    master, "tab accepts the suggested prompt", 10, transcript, width, height
                ),
            )
        )
        screen = screen_text(transcript, width, height)
        checks.append(
            (
                "dismissed second suggestion leaves the placeholder",
                "Ask anything" in screen and "add tests for subtract" not in screen,
            )
        )
        logs = argv_log.read_text().splitlines() if argv_log.exists() else []
        checks.append(
            (
                "the flag reaches the harness",
                any("--prompt-suggestions" in json.loads(line) for line in logs),
            )
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)

    # Leg 2: promptSuggestions off, the flag is not passed and no suggestion appears.
    home2 = root / "home-off"
    project2 = root / "project-off"
    claude_dir2 = root / "claude-off"
    bin_dir2 = root / "bin-off"
    for path in (home2, project2, claude_dir2, bin_dir2):
        path.mkdir()
    claude2 = bin_dir2 / "claude"
    claude2.write_text(FAKE_CLAUDE)
    claude2.chmod(0o755)
    argv_log2 = root / "argv-off.jsonl"
    env2 = os.environ.copy()
    env2.update(
        BATON_HOME=str(home2),
        CLAUDE_CONFIG_DIR=str(claude_dir2),
        PATH=f"{bin_dir2}:{env2.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_PROBE_ARGV_LOG=str(argv_log2),
    )
    transcript2 = bytearray()
    pid2, master2 = start_tui(binary, env2, project2, width, height)
    try:
        checks.append(
            ("composer off", wait_for_screen(master2, "Ask anything", 20, transcript2, width, height))
        )
        os.write(master2, b"add subtract()\r")
        checks.append(
            (
                "reply arrives off",
                wait_for_screen(master2, "SUGGEST_DONE", 20, transcript2, width, height),
            )
        )
        time.sleep(0.5)
        pump(master2, 0.2, transcript2)
        screen2 = screen_text(transcript2, width, height)
        checks.append(
            (
                "no suggestion without the setting",
                "add tests for subtract" not in screen2 and "Ask anything" in screen2,
            )
        )
        logs2 = argv_log2.read_text().splitlines() if argv_log2.exists() else []
        checks.append(
            (
                "the flag is not passed when off",
                bool(logs2) and all("--prompt-suggestions" not in json.loads(line) for line in logs2),
            )
        )
    finally:
        try:
            os.write(master2, b"\x03")
            pump(master2, 0.3, transcript2)
            os.write(master2, b"\x03")
        except OSError:
            pass
        reap(pid2, 5)

    result = {
        "passed": all(ok for _, ok in checks),
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for name, ok in checks:
        print(("PASS" if ok else "FAIL"), name)
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
