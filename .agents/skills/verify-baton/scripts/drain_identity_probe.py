#!/usr/bin/env python3
"""Prove host-assigned drain identity survives a stale echo with identical text.

The probe runs a real `baton serve` host and drives its socket with a seeded
failed Claude turn whose retry prompt has the same delivered text as an active
goal-prefixed queued follow-up. Two retries and one queue drain are issued in a
controlled order so the first retry emits `UserEcho` while the engine is blocked
on the second retry. The drain is then rejected while its pending record must
still exist. The restored queue row must contain the raw queued text, never the
goal-prefixed delivery, and no second restoration may happen.
"""

from __future__ import annotations

import argparse
import json
import os
import select
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import parse_qs, urlparse

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import binary_identity, unique_suffix  # noqa: E402


FAKE_CLAUDE = r'''#!/usr/bin/env python3
import os
import select
import sys
import time

if "--version" in sys.argv or "-v" in sys.argv:
    print("fake claude 1.0.0")
    sys.exit(0)

marker = os.environ.get("DRAIN_PROBE_PROMPTS")
if marker:
    with open(marker, "a", encoding="utf-8") as handle:
        handle.write("started\n")

for line in sys.stdin:
    if line.strip() and marker:
        with open(marker, "a", encoding="utf-8") as handle:
            handle.write("prompt\n")
    while True:
        ready, _, _ = select.select([sys.stdin], [], [], 0.5)
        if ready:
            data = sys.stdin.readline()
            if not data:
                sys.exit(0)
'''


def read_line(stream, timeout: float) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([stream], [], [], max(0.0, deadline - time.time()))
        if not ready:
            return None
        line = stream.readline()
        if not line:
            return None
        return line.rstrip("\n")
    return None


def wait_for_host(process: subprocess.Popen[str], timeout: float) -> list[str]:
    assert process.stderr is not None
    lines: list[str] = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stderr, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        lines.append(line)
        if "host ready" in line:
            return lines
    raise RuntimeError("host did not become ready: " + "\n".join(lines))


def wait_for_url(process: subprocess.Popen[str], timeout: float) -> str:
    assert process.stdout is not None
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stdout, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        if line.startswith("baton://local#"):
            return line
    raise RuntimeError("pair printed no URL")


def socket_request(
    home: Path,
    grant_id: str,
    secret: str,
    request_id: int,
    command: str,
    args: dict,
    timeout: float = 20.0,
) -> dict:
    body = json.dumps(
        {
            "v": 1,
            "kind": "request",
            "id": request_id,
            "command": command,
            "grant_id": grant_id,
            "secret": secret,
            "args": args,
        }
    ) + "\n"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(timeout)
        client.connect(str(home / "serve.sock"))
        client.sendall(body.encode())
        response = bytearray()
        while not response.endswith(b"\n"):
            chunk = client.recv(65536)
            if not chunk:
                break
            response.extend(chunk)
    assert response, f"{command} returned no response"
    return json.loads(response.decode())


def read_rows(home: Path, query: str, params: tuple) -> list[tuple]:
    connection = sqlite3.connect(home / "baton.sqlite", timeout=5)
    try:
        return list(connection.execute(query, params))
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--padding-bytes", type=int, default=2_000_000)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-drain-identity-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"drain-identity-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("drain identity probe\n")
    wrapper = home / "fake_claude.py"
    wrapper.write_text(FAKE_CLAUDE)
    wrapper.chmod(0o755)
    prompts_path = root / "prompts.log"
    config = {
        "defaultProvider": "claude",
        "defaultMode": "single",
        "commandOverrides": {"claude": [sys.executable, str(wrapper)]},
        "notifications": {"probePadding": "x" * args.padding_bytes},
    }
    (home / "config.json").write_text(json.dumps(config) + "\n")

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["NO_COLOR"] = "1"
    env["DRAIN_PROBE_PROMPTS"] = str(prompts_path)
    for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CODEX_API_KEY"):
        env.pop(key, None)

    checks: dict[str, object] = {}
    summary: dict[str, object] = {
        "binary": binary_identity(binary),
        "padding_bytes": args.padding_bytes,
        "checks": checks,
        "passed": False,
    }
    proc: subprocess.Popen[str] | None = None
    started = time.time()
    try:
        proc = subprocess.Popen(
            [str(binary), "serve"],
            cwd=repo,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert proc.stdin is not None
        wait_for_host(proc, args.timeout)
        proc.stdin.write("pair --label drain-identity --scope read --scope operate\n")
        proc.stdin.flush()
        url = wait_for_url(proc, args.timeout)
        query = parse_qs(urlparse(url).fragment)
        grant_id = query["grant"][0]
        secret = query["secret"][0]
        summary["url_redacted"] = url.split("secret=", 1)[0] + "secret=<redacted>"

        created = socket_request(
            home,
            grant_id,
            secret,
            1,
            "thread-create",
            {
                "cwd": str(repo),
                "provider": "claude",
                "model": "fake-model",
                "permission_mode": "default",
                "title": "drain identity probe",
            },
        )
        checks["thread create"] = created.get("ok") is True
        if not created.get("ok"):
            raise RuntimeError(f"thread-create failed: {created}")
        thread_id = created["result"]["thread"]["id"]
        summary["thread_id"] = thread_id

        goal = socket_request(
            home,
            grant_id,
            secret,
            2,
            "thread-goal",
            {"thread": thread_id, "action": "set", "goal": "ship"},
        )
        checks["goal active"] = (
            goal.get("ok") is True
            and goal["result"]["thread"]["goal"] == "ship"
            and goal["result"]["thread"]["goal_status"] == "active"
        )
        if not checks["goal active"]:
            raise RuntimeError(f"thread-goal failed: {goal}")

        # Seed a failed turn whose retry prompt is exactly the delivered text a
        # goal-prefixed drain of "continue" produces.
        now = datetime.now(timezone.utc).isoformat()
        prefixed = "[goal: ship]\ncontinue"
        connection = sqlite3.connect(home / "baton.sqlite", timeout=5)
        try:
            connection.execute(
                "INSERT INTO turns (thread_id, turn, provider, model, phase, error, started_at, ended_at)"
                " VALUES (?, 1, 'claude', 'fake-model', 'failed', 'probe seed', ?, ?)",
                (thread_id, now, now),
            )
            connection.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at)"
                " VALUES (?, 1, 'user', 'claude', 'fake-model', ?, ?)",
                (thread_id, prefixed, now),
            )
            connection.commit()
        finally:
            connection.close()

        started_at = time.time()
        first_retry = socket_request(
            home,
            grant_id,
            secret,
            3,
            "retry",
            {"thread": thread_id, "turn": 1, "idempotency_key": "drain-probe-retry-1"},
        )
        checks["first retry accepted"] = (
            first_retry.get("ok") is True
            and first_retry["result"].get("accepted") is True
        )
        if not checks["first retry accepted"]:
            raise RuntimeError(f"first retry failed: {first_retry}")
        first_retry_returned = time.time()

        second_retry = socket_request(
            home,
            grant_id,
            secret,
            4,
            "retry",
            {"thread": thread_id, "turn": 1, "idempotency_key": "drain-probe-retry-2"},
        )
        checks["second retry accepted before the turn row"] = (
            second_retry.get("ok") is True
            and second_retry["result"].get("accepted") is True
        )
        if not checks["second retry accepted before the turn row"]:
            raise RuntimeError(
                "second retry did not reach the engine before the direct turn row "
                f"(increase --padding-bytes): {second_retry}"
            )
        second_retry_returned = time.time()

        # A third accepted retry sits in the engine command channel before the
        # queued drain. The second and third retries each wait for the running
        # turn claim, so the drain rejection cannot be emitted until well after
        # the direct turn's echo.
        third_retry = socket_request(
            home,
            grant_id,
            secret,
            5,
            "retry",
            {"thread": thread_id, "turn": 1, "idempotency_key": "drain-probe-retry-3"},
        )
        checks["third retry accepted before the turn row"] = (
            third_retry.get("ok") is True
            and third_retry["result"].get("accepted") is True
        )
        if not checks["third retry accepted before the turn row"]:
            raise RuntimeError(
                "third retry did not reach the engine before the direct turn row "
                f"(increase --padding-bytes): {third_retry}"
            )
        third_retry_returned = time.time()

        queued = socket_request(
            home,
            grant_id,
            secret,
            6,
            "queue-add",
            {"thread": thread_id, "text": "continue", "idempotency_key": "drain-probe-queue-add"},
        )
        checks["queued raw follow-up"] = (
            queued.get("ok") is True and queued["result"].get("queued") is True
        )
        if not checks["queued raw follow-up"]:
            raise RuntimeError(f"queue-add failed: {queued}")

        drained = socket_request(
            home,
            grant_id,
            secret,
            7,
            "queue-drain",
            {"thread": thread_id, "idempotency_key": "drain-probe-queue-drain"},
        )
        checks["queue drain delivered"] = (
            drained.get("ok") is True
            and drained["result"].get("drained") is True
            and drained["result"].get("busy") is False
            and drained["result"].get("text") == "continue"
        )
        if not checks["queue drain delivered"]:
            raise RuntimeError(
                "queue-drain did not register before the direct turn row "
                f"(increase --padding-bytes): {drained}"
            )
        queue_drain_returned = time.time()

        # At the moment the drain returns, its pending record exists and the
        # direct turn has not written a row yet, so its UserEcho has not been
        # emitted.
        rows_at_drain = read_rows(
            home,
            "SELECT turn, phase FROM turns WHERE thread_id = ? AND turn = 2",
            (thread_id,),
        )
        queue_at_drain = read_rows(
            home,
            "SELECT text FROM queued_messages WHERE thread_id = ?",
            (thread_id,),
        )
        direct_absent_at_drain = not rows_at_drain
        queue_empty_at_drain = not queue_at_drain

        # The direct retry writes its turn row, emits UserEcho, then starts the
        # provider while the engine is blocked on the second and third retries.
        deadline = time.time() + 10
        direct_seen = False
        provider_started = False
        direct_started = time.time()
        queue_at_start: list[tuple] = []
        while time.time() < deadline:
            rows = read_rows(
                home,
                "SELECT turn, phase FROM turns WHERE thread_id = ? AND turn = 2",
                (thread_id,),
            )
            if rows and not direct_seen:
                direct_seen = True
                direct_started = time.time()
                queue_at_start = read_rows(
                    home,
                    "SELECT text FROM queued_messages WHERE thread_id = ?",
                    (thread_id,),
                )
            if prompts_path.exists() and "started" in prompts_path.read_text().splitlines():
                provider_started = True
                break
            time.sleep(0.01)
        direct_provider_started = time.time()
        checks["direct retry started while drain pending"] = (
            direct_seen
            and direct_absent_at_drain
            and queue_empty_at_drain
            and not queue_at_start
        )

        # Event ordering proof for the stale echo:
        # - the pending record existed before the direct turn row committed,
        #   and execute_turn sends UserEcho immediately after that commit;
        # - the third retry sits ahead of the queued drain in the engine's
        #   command channel and waits up to 500 ms for the running turn claim,
        #   so the drain rejection cannot be emitted until after that wait;
        # - a direct turn echoed within 350 ms of the third retry returning is
        #   therefore well before the drain rejection, and the single host
        #   engine-event channel delivers that stale echo while the drain is
        #   still pending.
        direct_after_third_ms = (direct_started - third_retry_returned) * 1000
        echo_before_rejection = provider_started and 0 <= direct_after_third_ms <= 350
        checks["stale echo handled before drain rejection"] = (
            direct_absent_at_drain
            and queue_empty_at_drain
            and echo_before_rejection
        )
        summary["ordering"] = {
            "direct_absent_at_drain": direct_absent_at_drain,
            "queue_empty_at_drain": queue_empty_at_drain,
            "provider_started": provider_started,
            "direct_after_third_retry_ms": round(direct_after_third_ms),
            "max_direct_after_third_retry_ms": 350,
            "engine_retry_wait_ms": 500,
        }
        summary["timings_ms"] = {
            "first_retry_returned": round((first_retry_returned - started_at) * 1000),
            "second_retry_returned": round((second_retry_returned - started_at) * 1000),
            "third_retry_returned": round((third_retry_returned - started_at) * 1000),
            "queue_drain_returned": round((queue_drain_returned - started_at) * 1000),
            "direct_turn_started": round((direct_started - started_at) * 1000),
            "direct_after_queue_drain": round((direct_started - queue_drain_returned) * 1000),
            "direct_provider_started": round((direct_provider_started - started_at) * 1000),
        }

        restored: list[str] | None = None
        audit_count = 0
        restored_at = time.time()
        deadline = time.time() + 10
        while time.time() < deadline:
            rows = read_rows(
                home,
                "SELECT text FROM queued_messages WHERE thread_id = ? ORDER BY id",
                (thread_id,),
            )
            audits = read_rows(
                home,
                "SELECT COUNT(*) FROM audit_events"
                " WHERE action = 'queue.add' AND thread_id = ?",
                (thread_id,),
            )
            audit_count = audits[0][0]
            if rows and audit_count == 2:
                restored = [row[0] for row in rows]
                restored_at = time.time()
                break
            time.sleep(0.01)
        checks["rejected drain restored the raw follow-up"] = restored == ["continue"]
        checks["restored exactly once"] = restored == ["continue"]
        checks["restore audited"] = audit_count == 2
        summary["timings_ms"]["drain_restored"] = round((restored_at - started_at) * 1000)
        summary["restored_queue"] = restored
        summary["queue_add_audits"] = audit_count
        summary["elapsed_ms"] = round((time.time() - started) * 1000)
        summary["prompts_seen"] = (
            prompts_path.read_text().splitlines() if prompts_path.exists() else []
        )

        passed = all(bool(value) for value in checks.values())
        summary["passed"] = passed
    except Exception as error:  # noqa: BLE001
        summary["error"] = str(error)
        summary["passed"] = False
    finally:
        if proc is not None:
            if proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
            summary["host_returncode"] = proc.returncode
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                try:
                    if stream is not None:
                        stream.close()
                except OSError:
                    pass
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "drain-identity-latest.path").write_text(str(evidence))
        shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(summary, indent=2))
    return 0 if summary.get("passed") is True else 1


if __name__ == "__main__":
    sys.exit(main())
