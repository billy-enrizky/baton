#!/usr/bin/env python3
"""Write the helper update feed manifest for a release.

The manifest maps every supported Rust target to its published archive URL and
SHA-256 digest. Baton's updater verifies the digest and the replacement
binary's --version before it replaces an executable.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path

ARCHIVES = {
    "aarch64-apple-darwin": "baton-aarch64-apple-darwin.tar.gz",
    "x86_64-apple-darwin": "baton-x86_64-apple-darwin.tar.gz",
    "aarch64-unknown-linux-gnu": "baton-aarch64-unknown-linux-gnu.tar.gz",
    "x86_64-unknown-linux-gnu": "baton-x86_64-unknown-linux-gnu.tar.gz",
    "x86_64-pc-windows-msvc": "baton-x86_64-pc-windows-msvc.zip",
}


def build_manifest(dist: Path, tag: str, repo: str) -> dict:
    version = tag if tag.startswith("v") else f"v{tag}"
    assets = {}
    for target, name in ARCHIVES.items():
        archive = dist / name
        if not archive.is_file():
            raise SystemExit(f"missing release archive: {archive}")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        assets[target] = {
            "url": f"https://github.com/{repo}/releases/download/{version}/{name}",
            "sha256": digest,
        }
    return {"schemaVersion": 1, "version": version, "assets": assets}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--dist", type=Path, required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--output", type=Path, default=None)
    args = parser.parse_args()
    manifest = build_manifest(args.dist, args.tag, args.repo)
    output = args.output or (args.dist / "update-manifest.json")
    output.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
