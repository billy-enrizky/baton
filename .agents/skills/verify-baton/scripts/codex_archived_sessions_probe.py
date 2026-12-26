#!/usr/bin/env python3
"""Prove `baton import` scans Codex archived_sessions and reads .jsonl.zst rollouts.

Builds an isolated codex home whose `sessions` folder is empty and whose flat
`archived_sessions` folder holds one compressed `.jsonl.zst` rollout, one plain
`.jsonl` rollout, and non-rollout noise. It drives the real `baton import` CLI
to prove the dry run lists both archived rollouts, ignores the noise, the import
stores both threads with their prompt text, and `baton search --all` finds the
decompressed message. With `--real-home`, it also copies the smallest real
`.jsonl.zst` archive and proves its id is listed. With `--old-binary`, it proves
the old binary lists no archived session.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402

ZSTD_ROLLOUT_B64 = (
    "KLUv/QRo3QYAss0oGXB5A0CpfwpvmWpNxiH5+o9dJL2236p0hQVdx2iU7cuPP+tv3rJv1SXyV/1V"
    "ffjxV/J9ulP10v7ZtFfVel9DSpaSwVsaQO9bAPU1pedKjvy4I+netLntVuS0+aqvLoCue/xPT+3U"
    "awns4ccFhFB4q1JUve8bR4Ymc5EhWSlNWn4sv2lT1enezpHbas+PFQjhECFMCiggUDgMaHBkS+V70"
    "/nMBRQAPSPUZypQYepUZQpr0zAYkJjvoWMdhiS1FpgRYAupoMQCmUNCJ0aGj3n4khIl7AyDl8sDs"
    "4GHdQ=="
)
ZSTD_ID = "zstrollout-0001"
PLAIN_ID = "plainrollout-002"
NOTES_ID = "notesrollout-003"
ZSTD_PROMPT = "archived zstd probe prompt alpha"
PLAIN_PROMPT = "archived plain probe prompt beta"
NOTES_PROMPT = "non rollout archive noise gamma"


def run(binary: Path, args: list[str], env: dict[str, str], timeout: float = 120.0):
    return subprocess.run(
        [str(binary), *args],
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def codex_lines(session_id: str, prompt: str) -> str:
    records = [
        {
            "timestamp": "2026-09-01T00:00:00.000Z",
            "type": "session_meta",
            "payload": {"id": session_id, "cwd": "/probe/project"},
        },
        {
            "timestamp": "2026-09-01T00:00:01.000Z",
            "type": "event_msg",
            "payload": {"type": "user_message", "message": prompt},
        },
        {
            "timestamp": "2026-09-01T00:00:02.000Z",
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": f"{prompt} reply"}],
            },
        },
    ]
    return "\n".join(json.dumps(record, separators=(",", ":")) for record in records)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--old-binary", default="")
    parser.add_argument(
        "--real-home",
        default=str(Path.home() / ".codex" / "archived_sessions"),
    )
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    old_binary = Path(args.old_binary).expanduser().resolve() if args.old_binary else None
    if old_binary is not None and not old_binary.is_file():
        print(f"missing old binary: {old_binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-codex-archived-"))
    home = root / "home"
    codex = root / "codex"
    archived = codex / "archived_sessions"
    claude = root / "claude"
    cursor = root / "cursor"
    grok = root / "grok"
    gemini = root / "gemini"
    project = root / "project"
    for path in (
        home,
        codex / "sessions",
        archived,
        claude,
        cursor,
        grok,
        gemini,
        project,
    ):
        path.mkdir(parents=True, exist_ok=True)
    env = dict(
        os.environ,
        BATON_HOME=str(home),
        GEMINI_HOME=str(gemini),
        BATON_OPENCODE_BIN=str(root / "no-opencode"),
    )
    checks: dict[str, bool] = {}
    values: dict[str, object] = {}

    (archived / f"rollout-2026-09-01T00-00-00-{ZSTD_ID}.jsonl.zst").write_bytes(
        base64.b64decode(ZSTD_ROLLOUT_B64)
    )
    (archived / f"rollout-2026-09-02T00-00-00-{PLAIN_ID}.jsonl").write_text(
        codex_lines(PLAIN_ID, PLAIN_PROMPT)
    )
    (archived / "notes.jsonl").write_text(codex_lines(NOTES_ID, NOTES_PROMPT))
    (archived / "notes.jsonl.zst").write_bytes(base64.b64decode(ZSTD_ROLLOUT_B64))

    real_id = None
    real_home = Path(args.real_home).expanduser()
    if real_home.is_dir():
        candidates = sorted(
            real_home.glob("*.jsonl.zst"), key=lambda path: path.stat().st_size
        )
        if candidates:
            chosen = candidates[0]
            match = re.search(
                r"rollout-\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-([0-9a-f-]{36})",
                chosen.name,
            )
            if match:
                shutil.copy2(chosen, archived / chosen.name)
                real_id = match.group(1)
                values["real_file"] = chosen.name
                values["real_id"] = real_id

    import_args = [
        "import",
        "--codex-home",
        str(codex),
        "--claude-home",
        str(claude),
        "--cursor-home",
        str(cursor),
        "--grok-home",
        str(grok),
        "-C",
        str(project),
        "--limit",
        "10",
    ]
    expected_imports = 2 + (1 if real_id else 0)

    dry_run = run(binary, [*import_args, "--dry-run"], env)
    values["dry_run_stdout"] = dry_run.stdout
    checks["dry_run_exit_zero"] = dry_run.returncode == 0
    checks["dry_run_lists_compressed_archived"] = (
        f"[dry-run] codex {ZSTD_ID[:8]}" in dry_run.stdout
        and ZSTD_PROMPT in dry_run.stdout
    )
    checks["dry_run_lists_plain_archived"] = (
        f"[dry-run] codex {PLAIN_ID[:8]}" in dry_run.stdout
        and PLAIN_PROMPT in dry_run.stdout
    )
    checks["dry_run_ignores_non_rollout"] = NOTES_ID[:8] not in dry_run.stdout
    if real_id:
        checks["dry_run_lists_real_archived"] = (
            f"[dry-run] codex {real_id[:8]}" in dry_run.stdout
        )

    imported = run(binary, import_args, env)
    values["import_stdout"] = imported.stdout
    values["import_stderr"] = imported.stderr
    checks["import_exit_zero"] = imported.returncode == 0
    checks["import_counts_archived_sessions"] = (
        f"imported {expected_imports}" in imported.stdout
    )

    search = run(binary, ["search", "--json", "--all", "probe", "prompt"], env)
    values["search_exit"] = search.returncode
    titles: list[str] = []
    providers: list[str] = []
    try:
        payload = json.loads(search.stdout)
        titles = [result.get("title", "") for result in payload.get("results", [])]
        providers = [result.get("provider", "") for result in payload.get("results", [])]
    except json.JSONDecodeError:
        values["search_stdout"] = search.stdout
    checks["search_finds_compressed_message"] = (
        search.returncode == 0
        and ZSTD_PROMPT in titles
        and "codex" in providers
    )
    checks["search_finds_plain_message"] = (
        search.returncode == 0 and PLAIN_PROMPT in titles
    )
    checks["search_excludes_non_rollout"] = all(
        NOTES_PROMPT not in title for title in titles
    )
    values["search_titles"] = titles

    if old_binary is not None:
        old_root = root / "old"
        old_home = old_root / "home"
        old_codex = old_root / "codex"
        (old_codex / "archived_sessions").mkdir(parents=True, exist_ok=True)
        (old_codex / "sessions").mkdir(parents=True, exist_ok=True)
        old_home.mkdir(parents=True, exist_ok=True)
        for path in archived.iterdir():
            shutil.copy2(path, old_codex / "archived_sessions" / path.name)
        old_env = dict(env, BATON_HOME=str(old_home))
        old_dry = run(
            old_binary,
            [
                "import",
                "--dry-run",
                "--codex-home",
                str(old_codex),
                "--claude-home",
                str(claude),
                "--cursor-home",
                str(cursor),
                "--grok-home",
                str(grok),
                "-C",
                str(project),
                "--limit",
                "10",
            ],
            old_env,
        )
        values["old_dry_run_stdout"] = old_dry.stdout
        checks["old_binary_lists_no_archived"] = (
            old_dry.returncode == 0 and "[dry-run]" not in old_dry.stdout
        )
        values["old_binary"] = binary_identity(old_binary)

    passed = bool(checks) and all(checks.values())
    evidence = Path(args.evidence_dir) / f"codex-archived-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {
        "passed": passed,
        "checks": checks,
        "values": values,
        "evidence": str(evidence),
        "binary": binary_identity(binary),
    }
    (evidence / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    )
    (Path(args.evidence_dir) / "codex-archived-latest.path").write_text(str(evidence))
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
