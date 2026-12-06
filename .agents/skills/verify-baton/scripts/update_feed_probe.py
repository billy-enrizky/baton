#!/usr/bin/env python3
"""Prove a policy-selected update feed replaces the running binary safely.

The probe serves a local manifest and archive. A copied Baton binary downloads
the archive, verifies its SHA-256, checks the replacement's `--version`, and
replaces itself. A second copy receives a manifest with a wrong checksum and
must keep the original binary. No model turn is spent.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import io
import json
import os
import platform
import shutil
import socket
import sys
import tarfile
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import binary_identity  # noqa: E402


def target_key() -> str | None:
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin":
        if machine in ("arm64", "aarch64"):
            return "aarch64-apple-darwin"
        if machine in ("x86_64", "amd64"):
            return "x86_64-apple-darwin"
    if system == "Linux":
        if machine in ("aarch64", "arm64"):
            return "aarch64-unknown-linux-gnu"
        if machine in ("x86_64", "amd64"):
            return "x86_64-unknown-linux-gnu"
    return None


def make_archive(path: Path, version: str) -> bytes:
    script = f"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'baton {version}'; exit 0; fi\necho 'fake baton {version}'\n".encode()
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        info = tarfile.TarInfo("baton")
        info.size = len(script)
        info.mode = 0o755
        archive.addfile(info, io.BytesIO(script))
    data = buffer.getvalue()
    path.write_bytes(data)
    return data


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def run_update(binary: Path, home: Path, policy: Path) -> tuple[int, str]:
    import subprocess

    output = subprocess.run(
        [str(binary), "update"],
        env={
            **os.environ,
            "BATON_HOME": str(home),
            "BATON_POLICY_FILE": str(policy),
        },
        capture_output=True,
        text=True,
        timeout=60,
    )
    return output.returncode, output.stdout + output.stderr


def version_of(binary: Path) -> str:
    import subprocess

    output = subprocess.run(
        [str(binary), "--version"], capture_output=True, text=True, timeout=10
    )
    return (output.stdout + output.stderr).strip()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    target = target_key()
    if target is None:
        print("custom-feed self-update is not supported on this platform", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-update-feed-"))
    server_root = root / "server"
    evidence = Path(args.evidence_dir) / f"update-feed-{int(time.time())}"
    for path in (server_root, evidence):
        path.mkdir(parents=True, exist_ok=True)
    asset_name = f"baton-{target}.tar.gz"
    archive_path = server_root / asset_name
    archive = make_archive(archive_path, "9.9.9")
    digest = hashlib.sha256(archive).hexdigest()
    port = free_port()
    asset_url = f"http://127.0.0.1:{port}/{asset_name}"
    manifest = {
        "schemaVersion": 1,
        "version": "9.9.9",
        "assets": {target: {"url": asset_url, "sha256": digest}},
    }
    (server_root / "manifest.json").write_text(json.dumps(manifest) + "\n")
    bad_manifest = {
        "schemaVersion": 1,
        "version": "9.9.9",
        "assets": {
            target: {
                "url": asset_url,
                "sha256": "0" * 64,
            }
        },
    }
    (server_root / "bad-manifest.json").write_text(json.dumps(bad_manifest) + "\n")

    handler = lambda *handler_args, **handler_kwargs: http.server.SimpleHTTPRequestHandler(
        *handler_args, directory=str(server_root), **handler_kwargs
    )
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    passed = False
    error = None
    result = {}
    try:
        # A successful replacement.
        home = root / "home-ok"
        home.mkdir()
        bin_ok = root / "bin-ok"
        bin_ok.mkdir()
        copied = bin_ok / "baton"
        shutil.copy2(binary, copied)
        policy = root / "policy-ok.json"
        policy.write_text(
            json.dumps(
                {
                    "schemaVersion": 1,
                    "organization": "Example Corp",
                    "limits": {
                        "updates": {
                            "mode": "auto",
                            "feedUrl": f"http://127.0.0.1:{port}/manifest.json",
                        }
                    },
                }
            )
            + "\n"
        )
        code, output = run_update(copied, home, policy)
        result["ok_exit"] = code
        result["ok_output"] = output
        (evidence / "update-ok.txt").write_text(output + "\n")
        if code != 0 or "updated to 9.9.9" not in output:
            raise RuntimeError(f"successful update failed: {output}")
        final = version_of(copied)
        result["final_version"] = final
        if "baton 9.9.9" not in final:
            raise RuntimeError(f"replacement did not report 9.9.9: {final}")

        # A checksum mismatch must leave the original binary untouched.
        home_bad = root / "home-bad"
        home_bad.mkdir()
        bin_bad = root / "bin-bad"
        bin_bad.mkdir()
        original = bin_bad / "baton"
        shutil.copy2(binary, original)
        before = version_of(original)
        bad_policy = root / "policy-bad.json"
        bad_policy.write_text(
            json.dumps(
                {
                    "schemaVersion": 1,
                    "organization": "Example Corp",
                    "limits": {
                        "updates": {
                            "mode": "auto",
                            "feedUrl": f"http://127.0.0.1:{port}/bad-manifest.json",
                        }
                    },
                }
            )
            + "\n"
        )
        code, output = run_update(original, home_bad, bad_policy)
        result["bad_exit"] = code
        result["bad_output"] = output
        (evidence / "update-bad.txt").write_text(output + "\n")
        if code == 0 or "checksum mismatch" not in output:
            raise RuntimeError(f"bad checksum was not refused: {output}")
        after = version_of(original)
        result["bad_before"] = before
        result["bad_after"] = after
        if after != before:
            raise RuntimeError("a checksum failure replaced the original binary")
        (evidence / "manifest.json").write_text(json.dumps(manifest) + "\n")
        (evidence / "bad-manifest.json").write_text(json.dumps(bad_manifest) + "\n")
        (evidence / "policy-ok.json").write_text(policy.read_text())
        (evidence / "policy-bad.json").write_text(bad_policy.read_text())
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        server.shutdown()
        server.server_close()
        summary = {
            "passed": passed and error is None,
            "binary": binary_identity(binary),
            "target": target,
            "error": error,
            "result": result,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
