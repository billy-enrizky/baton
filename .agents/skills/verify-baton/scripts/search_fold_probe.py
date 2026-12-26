#!/usr/bin/env python3
"""Prove /find and baton search fold accents, case, and Unicode scripts.

The CLI leg seeds one store with accented, decomposed, Thai, Greek, Sinhala,
compatibility jamo, macron-composed Latin, double-struck capital, and
multibyte-window text and runs `baton search` on the real binary. The TUI leg
drives `/find` in a real PTY for the same text. The `needle` message sits more
than 30 bytes into a line of two-byte characters, which used to slice a
character in half and panic.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

MESSAGES = [
    "Café résumé",
    "re\u0301sume\u0301 decomposed",
    "ท\u0e4d\u0e32 am",
    "ක්‍ය conjunct",
    "é" * 40 + " needle",
    "ΟΔΟΣ final sigma",
    "STRASSE",
    "ㄱㅏ jamo",
    "ǣ macron",
    "ℤ zone",
]


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def wait_no_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle not in screen_text(transcript, width, height):
            return True
    return False


def picker_rows(transcript: bytearray, width: int, height: int) -> list[str]:
    lines = screen_text(transcript, width, height).splitlines()
    for index, line in enumerate(lines):
        if "find | " in line:
            rows = []
            for row in lines[index + 1 :]:
                if "└" in row:
                    break
                rows.append(row)
            return rows
    return []


def run_search(binary: Path, project: Path, env: dict[str, str], query: str) -> tuple[dict, float]:
    started = time.perf_counter()
    result = subprocess.run(
        [str(binary), "search", query, "--json"],
        cwd=str(project),
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    elapsed_ms = (time.perf_counter() - started) * 1000
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or f"baton search {query!r} failed")
    return json.loads(result.stdout), elapsed_ms


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-search-fold-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    evidence = Path(args.evidence_dir) / f"search-fold-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    timings: dict[str, float] = {}
    error = None
    exit_code = None
    thread_id = None
    try:
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
        subprocess.run(
            ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
        )
        subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
        (project / "README.md").write_text("search fold probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
        project = project.resolve()
        env = os.environ.copy()
        env.update(
            BATON_HOME=str(home),
            BATON_TEST_NO_AUTO_IMPORT="1",
            TERM="xterm-256color",
            COLORTERM="truecolor",
        )
        env.pop("NO_COLOR", None)

        created = subprocess.run(
            [str(binary), "new", "-C", str(project), "Café Planning"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if created.returncode != 0:
            raise RuntimeError(created.stderr.strip() or "baton new failed")
        listed = subprocess.run(
            [str(binary), "threads", "-C", str(project), "--json"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        thread_id = json.loads(listed.stdout)[0]["thread_id"]

        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute("BEGIN")
        for turn, text in enumerate(MESSAGES, start=1):
            connection.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
                "VALUES (?, ?, 'assistant', NULL, NULL, ?, ?)",
                (thread_id, turn, text, f"2026-01-01T00:00:{turn:02d}.000Z"),
            )
        connection.commit()
        connection.close()

        cli_cases = [
            ("cafe", 10, "Café résumé", "accents fold for a title and a message"),
            ("résumé", 2, "re\u0301sume\u0301 decomposed", "decomposed spelling matches"),
            ("ทำ", 1, "ท\u0e4d\u0e32 am", "composed Thai SARA AM matches decomposed"),
            ("οδοσ", 1, "ΟΔΟΣ final sigma", "Greek final sigma folds"),
            ("straße", 1, "STRASSE", "sharp s expands"),
            ("ක්‍ය", 1, "ක්‍ය conjunct", "Sinhala conjunct matches"),
            ("가", 1, "ㄱㅏ jamo", "compatibility jamo composes across graphemes"),
            ("ae", 1, "ǣ macron", "macron over ae folds like ae"),
            ("z", 1, "ℤ zone", "double-struck capital lowercases after NFKC"),
        ]
        cli_results = {}
        for query, expected_count, expected_text, label in cli_cases:
            payload, elapsed = run_search(binary, project, env, query)
            results = payload["results"]
            cli_results[query] = [
                {"thread_id": row["thread_id"], "text": row["text"], "title": row["title"]}
                for row in results
            ]
            checks[f"search {query}: {label}"] = (
                len(results) == expected_count
                and any(row["text"] == expected_text for row in results)
            )
            timings[f"search {query} ms"] = round(elapsed, 1)
        (evidence / "search.json").write_text(json.dumps(cli_results, ensure_ascii=False, indent=2))

        pid, master = pty.fork()
        if pid == 0:
            os.chdir(project)
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "-C", str(project), "-t", thread_id],
                env,
            )
        set_size(master, args.width, args.height)
        transcript = bytearray()
        try:
            checks["tui ready"] = wait_screen(
                master, "Ask anything", 20, transcript, args.width, args.height
            )
            pump(master, 0.6, transcript)
            tui_cases = [
                ("cafe", "find | 1 match", "Café"),
                ("résumé", "find | 2 matches", None),
                ("ทำ", "find | 1 match", None),
                ("ක්‍ය", "find | 1 match", None),
                ("οδοσ", "find | 1 match", None),
                ("straße", "find | 1 match", None),
                ("가", "find | 1 match", "jamo"),
                ("ae", "find | 1 match", "ǣ"),
                ("z", "find | 1 match", "ℤ"),
                ("needle", "find | 1 match", "needle"),
            ]
            for query, header, expected_row in tui_cases:
                os.write(master, f"/find {query}\r".encode("utf-8"))
                checks[f"tui /find {query}"] = wait_screen(
                    master, header, 8, transcript, args.width, args.height
                )
                if expected_row is not None:
                    rows = picker_rows(transcript, args.width, args.height)
                    checks[f"tui /find {query}: row keeps {expected_row}"] = any(
                        expected_row in row for row in rows
                    )
                os.write(master, b"\x1b")
                checks[f"tui /find {query}: closes"] = wait_no_screen(
                    master, "find | ", 4, transcript, args.width, args.height
                )
        finally:
            try:
                os.write(master, b"/quit\r")
            except OSError:
                pass
            pump(master, 0.4, transcript)
            try:
                os.close(master)
            except OSError:
                pass
            exit_code = reap(pid, 5)
        checks["tui exits cleanly"] = exit_code == 0
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    passed = error is None and all(checks.values()) and bool(checks)
    summary = {
        "passed": passed,
        "checks": checks,
        "timings_ms": timings,
        "error": error,
        "exit_code": exit_code,
        "thread_id": thread_id,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    )
    (Path(args.evidence_dir) / "search-fold-latest.path").write_text(str(evidence))
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
