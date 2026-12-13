#!/usr/bin/env python3
"""Prove the ACP Registry bearer token is sent only when configured."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

FIXTURE = {
    "version": "1.0.0",
    "agents": [
        {
            "id": "alpha-acp",
            "name": "Alpha",
            "version": "1.2.3",
            "description": "An alpha agent",
            "distribution": {"npx": {"package": "alpha@1.2.3", "args": ["--acp"]}},
        }
    ],
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    requests: list[str | None] = []

    def log_message(self, *_args):
        return

    def do_GET(self):
        authorization = self.headers.get("authorization")
        Handler.requests.append(authorization)
        if authorization != "Bearer probe-token":
            body = b"unauthorized"
            self.send_response(401)
        else:
            body = json.dumps(FIXTURE).encode()
            self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    url = f"http://127.0.0.1:{port}/registry.json"
    checks: dict[str, bool] = {}
    try:
        env = os.environ.copy()
        env["BATON_ACP_REGISTRY_TOKEN"] = "probe-token"
        authed = subprocess.run(
            [str(binary), "registry", "alpha", "--json", "--url", url],
            capture_output=True,
            text=True,
            env=env,
            timeout=30,
        )
        checks["authed exit"] = authed.returncode == 0
        checks["authed agent"] = "alpha-acp" in authed.stdout
        checks["authed header"] = Handler.requests[-1] == "Bearer probe-token"

        env.pop("BATON_ACP_REGISTRY_TOKEN", None)
        denied = subprocess.run(
            [str(binary), "registry", "alpha", "--json", "--url", url],
            capture_output=True,
            text=True,
            env=env,
            timeout=30,
        )
        checks["unauthed fails"] = denied.returncode != 0
        checks["unauthed names 401"] = "401" in (denied.stderr + denied.stdout)
        checks["unauthed header absent"] = Handler.requests[-1] is None

        evidence = Path(args.evidence_dir) / f"registry-auth-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        summary = {
            "checks": checks,
            "passed": all(checks.values()),
            "evidence": str(evidence),
            "requests": Handler.requests,
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
        return 0 if summary["passed"] else 1
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
