#!/usr/bin/env python3
"""Prove `/limits` reads a snapshot from an idle harness in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import sys
import tempfile
import time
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

FAKE_CODEX = '''#!/usr/bin/env python3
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


def snapshot(used, spend_used, remaining):
    return {
        "limitName": "Gateway",
        "primary": {"usedPercent": used, "windowDurationMins": 300, "resetsAt": 1767000000},
        "secondary": {"usedPercent": 48, "windowDurationMins": 10080, "resetsAt": None},
        "credits": {"hasCredits": True, "unlimited": False, "balance": "12.50"},
        "individualLimit": {
            "unit": "usd",
            "limit": "25000",
            "used": spend_used,
            "remainingPercent": remaining,
            "resetsAt": 1767000000,
        },
        "spendControlReached": False,
    }


reads = 0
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
        credits = [
            {
                "id": "credit-soon",
                "resetType": "codexRateLimits",
                "status": "available",
                "grantedAt": int(time.time()) - 3600,
                "expiresAt": int(time.time()) + 7200,
            },
            {
                "id": "credit-used",
                "resetType": "codexRateLimits",
                "status": "redeemed",
                "grantedAt": int(time.time()) - 7200,
                "expiresAt": int(time.time()) + 60,
            },
        ]
        # Reads 1 and 2 are full work snapshots, read 3 is a credit-only
        # reply for work, read 4 is a full personal snapshot, read 5 is a
        # credit-only reply for work after switching back, and read 6 is the
        # final full work snapshot with an explicit zero count.
        if reads == 1:
            snapshot_value = snapshot(12, "8000", 68)
            result = {
                "rateLimits": snapshot_value,
                "rateLimitsByLimitId": {"codex": snapshot_value},
                "rateLimitResetCredits": {"availableCount": 2, "credits": credits},
            }
        elif reads == 2:
            snapshot_value = snapshot(34, "12000", 52)
            result = {
                "rateLimits": snapshot_value,
                "rateLimitsByLimitId": {"codex": snapshot_value},
                "rateLimitResetCredits": {"availableCount": 2, "credits": credits},
            }
        elif reads == 3:
            result = {"rateLimitResetCredits": {"availableCount": 1, "credits": credits}}
        elif reads == 4:
            snapshot_value = snapshot(77, "21000", 16)
            result = {
                "rateLimits": snapshot_value,
                "rateLimitsByLimitId": {"codex": snapshot_value},
                "rateLimitResetCredits": {"availableCount": 5, "credits": credits},
            }
        elif reads == 5:
            result = {"rateLimitResetCredits": {"availableCount": 0, "credits": []}}
        else:
            snapshot_value = snapshot(51, "15000", 40)
            result = {
                "rateLimits": snapshot_value,
                "rateLimitsByLimitId": {"codex": snapshot_value},
                "rateLimitResetCredits": {"availableCount": 0, "credits": []},
            }
        send({"jsonrpc": "2.0", "id": request_id, "result": result})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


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


def stored_binding_rows(home: Path) -> list[dict]:
    connection = sqlite3.connect(home / "baton.sqlite")
    try:
        rows = connection.execute(
            "SELECT profile, codex_profile_digest, info FROM provider_rate_limits WHERE provider = 'codex' ORDER BY profile, codex_profile_digest"
        ).fetchall()
    finally:
        connection.close()
    return [
        {"profile": profile, "digest": digest, "info": json.loads(info)}
        for profile, digest, info in rows
    ]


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

    root = Path(tempfile.mkdtemp(prefix="baton-limits-probe-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    codex_home = root / "codex"
    reads_file = root / "reads.txt"
    evidence = Path(args.evidence_dir) / f"limits-probe-{int(time.time())}"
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
                "profiles": {
                    "codex": {
                        "work": {"mode": "subscription"},
                        "personal": {"mode": "subscription"},
                    }
                },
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
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["CLAUDE_CONFIG_DIR"] = str(empty_homes["claude"])
    env["GEMINI_HOME"] = str(empty_homes["gemini"])
    env["CURSOR_HOME"] = str(empty_homes["cursor"])
    env["GROK_HOME"] = str(empty_homes["grok"])
    env["XDG_CONFIG_HOME"] = str(empty_homes["xdg"])
    env["BATON_OPENCODE_BIN"] = str(root / "missing-opencode")
    for key in ("CODEX_API_KEY", "CODEX_API_KEY", "OPENAI_API_KEY"):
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

        os.write(master, b"/limits\r")
        expect_screen(
            master,
            [
                "12% used",
                "spend: 8000 / 25000 USD used, 68% remaining",
                "2 reset credits banked",
            ],
            "the first live snapshot did not render",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        first = screen_text(transcript, args.width, args.height)
        if "refreshing rate limits from codex" in first:
            raise RuntimeError("the in-flight line stayed after the snapshot arrived")
        (evidence / "first-screen.txt").write_text(first + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        expect_screen(
            master,
            [
                "34% used",
                "spend: 12000 / 25000 USD used, 52% remaining",
                "2 reset credits banked",
            ],
            "the second live snapshot did not render",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        second = screen_text(transcript, args.width, args.height)
        (evidence / "second-screen.txt").write_text(second + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        expect_screen(
            master,
            ["34% used", "1 reset credit banked"],
            "the credit-only reply did not keep quota evidence",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        third = screen_text(transcript, args.width, args.height)
        for kept in (
            "34% used",
            "spend: 12000 / 25000 USD used, 52% remaining",
            "1 reset credit banked",
        ):
            if kept not in third:
                raise RuntimeError(f"the credit-only reply erased quota evidence: {kept!r}")
        if "refreshing rate limits from codex" in third:
            raise RuntimeError("the in-flight line stayed after the credit-only reply")
        (evidence / "third-screen.txt").write_text(third + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/profile codex personal\r")
        expect_screen(
            master,
            ["codex profile set to personal"],
            "the profile switch to personal did not apply",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        expect_screen(
            master,
            [
                "77% used",
                "spend: 21000 / 25000 USD used, 16% remaining",
                "5 reset credits banked",
            ],
            "the personal snapshot did not render",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        fourth = screen_text(transcript, args.width, args.height)
        (evidence / "fourth-screen.txt").write_text(fourth + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/profile codex work\r")
        expect_screen(
            master,
            ["codex profile set to work"],
            "the profile switch back to work did not apply",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        expect_screen(
            master,
            ["34% used"],
            "the work quota did not survive a credit-only reply after a profile switch",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        fifth = screen_text(transcript, args.width, args.height)
        for kept in (
            "34% used",
            "spend: 12000 / 25000 USD used, 52% remaining",
        ):
            if kept not in fifth:
                raise RuntimeError(f"the work binding did not keep its quota evidence: {kept!r}")
        for leaked in ("77% used", "21000", "reset credit banked", "reset credits banked"):
            if leaked in fifth:
                raise RuntimeError(f"the work reply inherited another binding's data: {leaked!r}")
        (evidence / "fifth-screen.txt").write_text(fifth + "\n")

        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        expect_screen(
            master,
            [
                "51% used",
                "spend: 15000 / 25000 USD used, 40% remaining",
            ],
            "the zero-credit live snapshot did not render",
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        pump(master, 0.3, transcript)
        sixth = screen_text(transcript, args.width, args.height)
        for cleared in ("reset credit banked", "reset credits banked"):
            if cleared in sixth:
                raise RuntimeError("an explicit zero summary did not clear the banked reset credits")
        (evidence / "sixth-screen.txt").write_text(sixth + "\n")

        reads = reads_file.read_text().splitlines() if reads_file.exists() else []
        if len(reads) != 6:
            raise RuntimeError(f"expected six on-demand reads, saw {len(reads)}")
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        reaped = True
        rows = stored_binding_rows(home)
        (evidence / "binding-rows.json").write_text(json.dumps(rows, indent=2) + "\n")
        if len(rows) != 2:
            raise RuntimeError(f"expected two stored binding rows, saw {len(rows)}: {rows!r}")
        by_profile = {}
        for row in rows:
            profile = row["profile"]
            if profile in by_profile:
                raise RuntimeError(f"duplicate stored rows for profile {profile!r}: {rows!r}")
            by_profile[profile] = row
        if set(by_profile) != {"work", "personal"}:
            raise RuntimeError(
                f"expected one stored row per profile binding, saw {sorted(by_profile)}"
            )
        work = by_profile["work"]["info"]
        personal = by_profile["personal"]["info"]
        if work["primary"]["used_percent"] != 51:
            raise RuntimeError(f"the work row did not take its final snapshot: {work!r}")
        if work.get("reset_credits", {}).get("available_count") != 0:
            raise RuntimeError(f"the work row kept a stale credit count: {work!r}")
        if personal["primary"]["used_percent"] != 77:
            raise RuntimeError(f"the personal row was overwritten: {personal!r}")
        if personal.get("reset_credits", {}).get("available_count") != 5:
            raise RuntimeError(f"the personal row lost its credit count: {personal!r}")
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
        "reads": len(reads_file.read_text().splitlines()) if reads_file.exists() else 0,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
