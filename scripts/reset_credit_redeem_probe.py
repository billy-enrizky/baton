#!/usr/bin/env python3
"""Prove `/redeem` spends a banked Codex reset credit in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / ".agents/skills/verify-baton/scripts"))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_CODEX = """#!/usr/bin/env python3
import json
import os
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


def credit(credit_id, expires_at, title, description):
    return {
        "id": credit_id,
        "resetType": "codexRateLimits",
        "status": "available",
        "grantedAt": int(time.time()) - 3600,
        "expiresAt": expires_at,
        "title": title,
        "description": description,
    }


def snapshot(used):
    return {
        "limitName": "Gateway",
        "primary": {"usedPercent": used, "windowDurationMins": 300, "resetsAt": 1767000000},
    }


reads = 0
consumes = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "account/rateLimits/read":
        reads += 1
        marker = os.environ.get("BATON_PROBE_READS_FILE")
        if marker:
            with open(marker, "a", encoding="utf-8") as handle:
                handle.write(f"{reads}\\n")
        soon = int(time.time()) + 3600
        later = int(time.time()) + 7200
        if reads == 1:
            used = credit("redeemed", soon, "Used", "Already redeemed")
            used["status"] = "redeemed"
            credits = [
                credit("later", later, "Later reset", "Use before the week ends"),
                used,
                credit("earlier", soon, "Full reset", "Reset your current usage limits"),
            ]
            result = {
                "rateLimits": snapshot(12),
                "rateLimitsByLimitId": {"codex": snapshot(12)},
                "rateLimitResetCredits": {"availableCount": 2, "credits": credits},
            }
        elif reads == 6:
            result = {
                "rateLimits": snapshot(0),
                "rateLimitsByLimitId": {"codex": snapshot(0)},
                "rateLimitResetCredits": {"availableCount": 0, "credits": []},
            }
        else:
            result = {
                "rateLimits": snapshot(0),
                "rateLimitsByLimitId": {"codex": snapshot(0)},
                "rateLimitResetCredits": {
                    "availableCount": 1,
                    "credits": [credit("later", later, "Later reset", "Use before the week ends")],
                },
            }
        send({"jsonrpc": "2.0", "id": request_id, "result": result})
    elif method == "account/rateLimitResetCredit/consume":
        consumes += 1
        marker = os.environ.get("BATON_PROBE_CONSUME_FILE")
        if marker:
            with open(marker, "a", encoding="utf-8") as handle:
                handle.write(json.dumps({"index": consumes, "params": frame.get("params")}) + "\\n")
        if consumes == 1:
            send(
                {
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "error": {"code": -32000, "message": "reset engine unavailable"},
                }
            )
        elif consumes == 2:
            send({"jsonrpc": "2.0", "id": request_id, "result": {"outcome": "reset"}})
        elif consumes == 3:
            send({"jsonrpc": "2.0", "id": request_id, "result": {"outcome": "nothingToReset"}})
        else:
            send({"jsonrpc": "2.0", "id": request_id, "result": {"outcome": "noCredit"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"""


def write_fake_codex(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)
    return path


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        text = screen_text(transcript, width, height)
        if needle in text:
            return text
        time.sleep(0.05)
    return None


def expect_screen(
    fd: int,
    needles: list[str],
    failure: str,
    timeout: float,
    width: int,
    height: int,
    transcript: bytearray,
) -> str:
    text = ""
    for needle in needles:
        found = wait_for_screen(fd, needle, timeout, width, height, transcript)
        if found is None:
            raise RuntimeError(f"{failure}: missing {needle!r}")
        text = found
    return text


def consume_rows(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def read_count(path: Path) -> int:
    if not path.exists():
        return 0
    return len([line for line in path.read_text().splitlines() if line.strip()])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-redeem-probe-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    codex_home = root / "codex"
    reads_file = root / "reads.txt"
    consume_file = root / "consumes.jsonl"
    evidence = Path(args.evidence_dir) / f"reset-credit-redeem-probe-{int(time.time())}"
    empty_homes = {
        name: root / f"{name}-empty"
        for name in ("claude", "gemini", "cursor", "grok", "xdg")
    }
    for directory in (home, workdir, codex_home, evidence, *empty_homes.values()):
        directory.mkdir(parents=True, exist_ok=True)
    write_fake_codex(fake_bin)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "codex",
                "defaultMode": "single",
                "activeProfiles": {"codex": "work"},
                "profiles": {"codex": {"work": {"mode": "subscription"}}},
            }
        )
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["CODEX_HOME"] = str(codex_home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["BATON_PROBE_READS_FILE"] = str(reads_file)
    env["BATON_PROBE_CONSUME_FILE"] = str(consume_file)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["CLAUDE_CONFIG_DIR"] = str(empty_homes["claude"])
    env["GEMINI_HOME"] = str(empty_homes["gemini"])
    env["CURSOR_HOME"] = str(empty_homes["cursor"])
    env["GROK_HOME"] = str(empty_homes["grok"])
    env["XDG_CONFIG_HOME"] = str(empty_homes["xdg"])
    env["BATON_OPENCODE_BIN"] = str(root / "missing-opencode")
    for key in ("CODEX_API_KEY", "OPENAI_API_KEY"):
        env.pop(key, None)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    reaped = False
    passed = False
    error = None
    try:
        if wait_for_screen(master, "Ask anything", args.timeout, args.width, args.height, transcript) is None:
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        # Open the picker: credits sort earliest expiry first and only available
        # rows with ids are shown.
        os.write(master, b"/redeem\r")
        expect_screen(
            master,
            [
                "Usage limit resets",
                "2 available",
                "Full reset",
                "Later reset",
                "Cancel",
            ],
            "the reset picker did not render the available credits",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        first_picker = screen_text(transcript, args.width, args.height)
        if "❯ Full reset" not in first_picker:
            raise RuntimeError("the earliest-expiring credit is not the first picker row")
        if "Already redeemed" in first_picker or "Used" in first_picker:
            raise RuntimeError("a redeemed credit row reached the picker")
        if "refreshing rate limits" in first_picker:
            raise RuntimeError("the in-flight line stayed after the reset picker loaded")
        (evidence / "01-picker.txt").write_text(first_picker + "\n")
        if consume_rows(consume_file):
            raise RuntimeError("the picker spent a credit before confirmation")

        # The view-transition guard drops the same Enter for one second after
        # `/redeem` opened the picker, so let it expire before choosing a row.
        pump(master, 1.1, transcript)
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Use this reset?", "Full reset | Expires", "❯ No, go back", "Yes, use reset"],
            "the confirmation did not default to No",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        confirm_screen = screen_text(transcript, args.width, args.height)
        (evidence / "02-confirm.txt").write_text(confirm_screen + "\n")
        if consume_rows(consume_file):
            raise RuntimeError("opening the confirmation spent a credit")

        # Enter opened the confirmation, so wait out the transition guard
        # before pressing Enter on the default No.
        pump(master, 1.1, transcript)

        # Enter on the default No returns to the picker and sends nothing.
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Usage limit resets", "2 available"],
            "the default No did not return to the picker",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        if consume_rows(consume_file):
            raise RuntimeError("the default No spent a credit")

        # The default-No Enter returned to the picker, so wait out the guard
        # before reopening the confirmation.
        pump(master, 1.1, transcript)

        # y confirms and sends the consume with a fresh UUID key and the
        # earliest credit id.
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Use this reset?"],
            "the confirmation did not reopen",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"y")
        expect_screen(
            master,
            [
                "Couldn't reset usage. Please try again.",
                "Try again",
                "reset engine unavailable",
            ],
            "the consume error did not render the failure screen",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        failed_screen = screen_text(transcript, args.width, args.height)
        (evidence / "03-failed.txt").write_text(failed_screen + "\n")
        first_attempt = consume_rows(consume_file)
        if len(first_attempt) != 1:
            raise RuntimeError(f"expected one consume before the retry, saw {len(first_attempt)}")
        first_params = first_attempt[0]["params"]
        uuid.UUID(first_params.get("idempotencyKey", ""))
        if first_params.get("creditId") != "earlier":
            raise RuntimeError(f"the earliest credit id was not sent: {first_params!r}")

        # Enter on Try again reuses the same key and credit id.
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Usage reset. You have 1 usage limit reset left."],
            "the reset result did not report the remaining count",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        reset_screen = screen_text(transcript, args.width, args.height)
        (evidence / "04-reset.txt").write_text(reset_screen + "\n")
        attempts = consume_rows(consume_file)
        if len(attempts) != 2:
            raise RuntimeError(f"expected a retry consume, saw {len(attempts)}")
        retry_params = attempts[1]["params"]
        if retry_params != first_params:
            raise RuntimeError(
                f"the retry did not reuse the key and credit: {first_params!r} vs {retry_params!r}"
            )
        if read_count(reads_file) != 2:
            raise RuntimeError(
                f"expected the reset to refresh limits once (2 reads), saw {read_count(reads_file)}"
            )
        if "1% used" in reset_screen or "12% used" in reset_screen:
            raise RuntimeError("the reset result screen leaked a rate-limit report")
        (evidence / "consumes-after-reset.json").write_text(
            json.dumps(attempts, indent=2) + "\n"
        )

        # Close the result and run a NothingToReset attempt.
        os.write(master, b"\x1b")
        expect_screen(
            master,
            ["Ask anything"],
            "the reset result did not close",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"/redeem\r")
        expect_screen(
            master,
            ["Usage limit resets", "1 available", "Later reset"],
            "the second picker load did not show the remaining credit",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 1.1, transcript)
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Use this reset?", "Later reset | Expires"],
            "the second confirmation did not open",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"y")
        expect_screen(
            master,
            ["Your usage does not need a reset right now."],
            "NothingToReset did not render its message",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        (evidence / "05-nothing-to-reset.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        if read_count(reads_file) != 3:
            raise RuntimeError("NothingToReset must not refresh the limits")

        # A gone specific credit offers Try again, which reloads the picker.
        os.write(master, b"\x1b")
        expect_screen(
            master,
            ["Ask anything"],
            "the NothingToReset result did not close",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"/redeem\r")
        expect_screen(
            master,
            ["Usage limit resets", "1 available"],
            "the third picker load did not open",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 1.1, transcript)
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Use this reset?"],
            "the third confirmation did not open",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"y")
        expect_screen(
            master,
            [
                "That reset is no longer available. Refresh to see your current resets.",
                "Try again",
            ],
            "NoCredit for a specific credit did not offer a reload retry",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        (evidence / "06-gone.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        os.write(master, b"\r")
        expect_screen(
            master,
            ["Usage limit resets", "1 available", "Later reset"],
            "Try again did not reload the picker",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        if read_count(reads_file) != 5:
            raise RuntimeError(
                f"expected the reload retry to read limits once (5 reads), saw {read_count(reads_file)}"
            )
        pump(master, 0.3, transcript)
        (evidence / "07-reloaded.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        # Close the picker, then a zero count is a notice with no retry.
        os.write(master, b"\x1b")
        expect_screen(
            master,
            ["Ask anything"],
            "the reloaded picker did not close",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        os.write(master, b"/redeem\r")
        expect_screen(
            master,
            ["No usage limit resets are available."],
            "a zero count did not render the empty notice",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        zero_screen = screen_text(transcript, args.width, args.height)
        if "Try again" in zero_screen:
            raise RuntimeError("the zero-count notice offered a retry")
        (evidence / "08-zero.txt").write_text(zero_screen + "\n")
        if read_count(reads_file) != 6:
            raise RuntimeError(
                f"expected six limit reads, saw {read_count(reads_file)}"
            )

        final_attempts = consume_rows(consume_file)
        if len(final_attempts) != 4:
            raise RuntimeError(f"expected four consume requests, saw {len(final_attempts)}")
        keys = [row["params"].get("idempotencyKey") for row in final_attempts]
        for key in keys:
            uuid.UUID(key)
        if keys[0] != keys[1]:
            raise RuntimeError("the error retry did not keep its idempotency key")
        if keys[2] == keys[0] or keys[3] == keys[2]:
            raise RuntimeError("a new confirmation flow reused an idempotency key")
        if final_attempts[3]["params"].get("creditId") != "later":
            raise RuntimeError("the noCredit attempt did not send the later credit id")
        (evidence / "consumes.json").write_text(json.dumps(final_attempts, indent=2) + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        reaped = True
        passed = exit_code == 0
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        if not reaped:
            try:
                os.write(master, b"\x1b/quit\r")
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

    summary = {
        "passed": passed and error is None,
        "binary": binary_identity(binary),
        "error": error,
        "exit_code": exit_code,
        "reads": read_count(reads_file),
        "consumes": len(consume_rows(consume_file)),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
