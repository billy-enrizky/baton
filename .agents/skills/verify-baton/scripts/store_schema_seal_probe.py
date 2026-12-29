#!/usr/bin/env python3
"""Prove the store schema seal: migrate, reuse, repair, refuse, and start the TUI.

The probe creates a store with the previous release (schema 41), opens it with
the new binary, and checks the on-disk state: user_version moves to the current
schema, schema_seal names the current schema cookie, a second open reuses the
same seal, DDL from another writer makes the seal stale and the next open
repairs the dropped column and reseals, and the previous binary refuses the
upgraded store with schema_too_new. It then starts the TUI on the migrated store
and checks the composer renders and /quit exits cleanly.
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import binary_identity  # noqa: E402


def run_doctor(binary: Path, home: Path) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
    return subprocess.run(
        [str(binary), "doctor", "--json"],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
        check=False,
    )


def read_store(path: Path) -> dict[str, object]:
    connection = sqlite3.connect(path)
    try:
        user_version = connection.execute("PRAGMA user_version").fetchone()[0]
        cookie = connection.execute("PRAGMA schema_version").fetchone()[0]
        try:
            row = connection.execute(
                "SELECT seal_version, schema_version FROM schema_seal WHERE singleton = 1"
            ).fetchone()
            seal = list(row) if row else None
        except sqlite3.OperationalError:
            seal = None
        return {"user_version": user_version, "cookie": cookie, "seal": seal}
    finally:
        connection.close()


def has_column(path: Path, table: str, column: str) -> bool:
    connection = sqlite3.connect(path)
    try:
        row = connection.execute(
            "SELECT 1 FROM pragma_table_info(?) WHERE name = ?", (table, column)
        ).fetchone()
        return row is not None
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument(
        "--previous-binary",
        default=None,
        help="previous release binary that creates a schema-41 store and must refuse the upgraded store",
    )
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=30.0)
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    previous = Path(args.previous_binary).resolve() if args.previous_binary else None
    if previous is not None and not previous.is_file():
        print(f"missing previous binary: {previous}", file=sys.stderr)
        return 2

    checks: list[tuple[str, bool]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, bool(ok)))
        print(f"{'PASS' if ok else 'FAIL'} {name}{(': ' + detail) if detail else ''}")

    stamp = f"{int(time.time())}-{os.getpid()}"
    evidence = Path(args.evidence_dir) / f"store-schema-seal-{stamp}"
    evidence.mkdir(parents=True, exist_ok=True)
    state: dict[str, object] = {}

    with tempfile.TemporaryDirectory(prefix="baton-schema-seal-") as tmp:
        home = Path(tmp)
        store = home / "baton.sqlite"
        creator = previous if previous is not None else binary
        created = run_doctor(creator, home)
        check(
            "creator doctor exits 0",
            created.returncode == 0,
            created.stderr.strip()[:200] if created.returncode != 0 else "",
        )
        check("creator writes baton.sqlite", store.is_file())
        before = read_store(store)
        state["before"] = before
        if previous is not None:
            check(
                "previous release store predates the seal",
                before["user_version"] < 42 and before["seal"] is None,
                f"user_version {before['user_version']} seal {before['seal']}",
            )

        opened = run_doctor(binary, home)
        check(
            "new binary opens the store",
            opened.returncode == 0,
            opened.stderr.strip()[:200] if opened.returncode != 0 else "",
        )
        after = read_store(store)
        state["after_open"] = after
        check(
            "store migrates to the current schema",
            after["user_version"] == 42,
            f"user_version {after['user_version']}",
        )
        check(
            "store records a valid seal",
            after["seal"] == [42, after["cookie"]],
            f"seal {after['seal']} cookie {after['cookie']}",
        )

        again = run_doctor(binary, home)
        check("second open exits 0", again.returncode == 0)
        reused = read_store(store)
        check(
            "second open keeps the same seal",
            reused == after,
            f"{after} -> {reused}",
        )

        connection = sqlite3.connect(store)
        try:
            connection.execute("ALTER TABLE turns DROP COLUMN profile")
            connection.commit()
        finally:
            connection.close()
        dropped = read_store(store)
        state["after_ddl"] = dropped
        check(
            "external DDL bumps the schema cookie",
            dropped["cookie"] > reused["cookie"],
            f"{reused['cookie']} -> {dropped['cookie']}",
        )
        check(
            "dropped column is gone before repair",
            not has_column(store, "turns", "profile"),
        )

        repaired = run_doctor(binary, home)
        check(
            "open after DDL exits 0",
            repaired.returncode == 0,
            repaired.stderr.strip()[:200] if repaired.returncode != 0 else "",
        )
        check("drifted column is repaired", has_column(store, "turns", "profile"))
        fixed = read_store(store)
        state["after_repair"] = fixed
        check(
            "repair reseals at the new cookie",
            fixed["seal"] == [42, fixed["cookie"]],
            f"seal {fixed['seal']} cookie {fixed['cookie']}",
        )

        if previous is not None:
            refused = run_doctor(previous, home)
            check(
                "previous binary refuses the upgraded store",
                refused.returncode != 0
                and "schema_too_new" in (refused.stderr + refused.stdout),
                f"exit {refused.returncode}",
            )
            untouched = read_store(store)
            state["after_refusal"] = untouched
            check(
                "refusal leaves the store untouched",
                untouched == fixed,
                f"{fixed} -> {untouched}",
            )

        tui = subprocess.run(
            [
                sys.executable,
                str(Path(__file__).resolve().parent / "tui_probe.py"),
                "--binary",
                str(binary),
                "--home",
                str(home),
                "--command",
                "/status",
                "--expect",
                "adapters:",
                "--expect",
                "codex=",
                "--warmup",
                "5",
                "--evidence-dir",
                str(evidence / "tui"),
                "--timeout",
                str(args.timeout),
            ],
            capture_output=True,
            text=True,
            timeout=args.timeout + 30,
            check=False,
        )
        check(
            "TUI renders the migrated store and /quit exits cleanly",
            tui.returncode == 0,
            (tui.stdout + tui.stderr).strip()[-200:] if tui.returncode != 0 else "",
        )

    passed = sum(1 for _, ok in checks if ok)
    summary = {
        "probe": "store_schema_seal",
        "verified": bool(checks) and passed == len(checks),
        "checks": [{"name": name, "ok": ok} for name, ok in checks],
        "binary": binary_identity(binary),
        "previous_binary": binary_identity(previous) if previous is not None else None,
        "store_states": state,
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    print(json.dumps(summary))
    return 0 if summary["verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
