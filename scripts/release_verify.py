#!/usr/bin/env python3
"""Verify a release end to end without changing anything.

Checks, for one tag:
- the tag exists, is annotated, and its commit is on origin/main;
- Cargo.toml at the tag names the tag's version;
- the GitHub release exists with every platform archive and SHA256SUMS;
- each archive's API digest matches the SHA256SUMS entry;
- optionally, the Homebrew tap formula names the tag with the same digests;
- optionally, the installed binary reports the tag's version and commit.

Run with `uv run python scripts/release_verify.py --tag v0.4.340`.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

PLATFORMS = [
    "baton-aarch64-apple-darwin.tar.gz",
    "baton-x86_64-apple-darwin.tar.gz",
    "baton-aarch64-unknown-linux-gnu.tar.gz",
    "baton-x86_64-unknown-linux-gnu.tar.gz",
    "baton-x86_64-pc-windows-msvc.zip",
]
# Homebrew serves the macOS and Linux archives; the Windows zip has no formula.
TAP_PLATFORMS = [name for name in PLATFORMS if not name.endswith(".zip")]


def run(command: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(
        command, cwd=cwd, capture_output=True, text=True, check=False
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tag", required=True)
    parser.add_argument("--repo", default="billy-enrizky/baton")
    parser.add_argument("--remote", default="origin")
    parser.add_argument("--main-ref", default=None, help="defaults to <remote>/main")
    parser.add_argument("--tap", type=Path, default=None)
    parser.add_argument("--binary", type=Path, default=None)
    args = parser.parse_args()

    root = Path(__file__).resolve().parents[1]
    main_ref = args.main_ref or f"{args.remote}/main"
    checks: list[tuple[str, bool, str]] = []

    def record(name: str, passed: bool, detail: str = "") -> None:
        checks.append((name, passed, detail))

    tag_type = run(["git", "cat-file", "-t", args.tag], cwd=root)
    record(
        "tag_exists",
        tag_type.returncode == 0 and tag_type.stdout.strip() == "tag",
        tag_type.stdout.strip() or tag_type.stderr.strip(),
    )
    commit = run(["git", "rev-list", "-n", "1", args.tag], cwd=root)
    tag_commit = commit.stdout.strip()
    record("tag_commit_resolves", commit.returncode == 0 and bool(tag_commit), tag_commit)
    if tag_commit:
        ancestor = run(
            ["git", "merge-base", "--is-ancestor", tag_commit, main_ref], cwd=root
        )
        record(
            "tag_commit_on_main",
            ancestor.returncode == 0,
            f"{tag_commit} vs {main_ref}",
        )
        manifest = run(["git", "show", f"{args.tag}:Cargo.toml"], cwd=root)
        version_line = next(
            (
                line
                for line in manifest.stdout.splitlines()
                if line.strip().startswith("version")
            ),
            "",
        )
        expected = args.tag.removeprefix("v")
        record(
            "manifest_version_matches_tag",
            f'version = "{expected}"' in version_line,
            version_line or manifest.stderr.strip(),
        )

    release = run(
        [
            "gh",
            "release",
            "view",
            args.tag,
            "--repo",
            args.repo,
            "--json",
            "assets,isDraft",
        ]
    )
    release_ok = release.returncode == 0
    record("release_exists", release_ok, release.stderr.strip() if not release_ok else "")
    digests: dict[str, str] = {}
    if release_ok:
        payload = json.loads(release.stdout)
        record("release_not_draft", payload.get("isDraft") is False)
        for asset in payload.get("assets", []):
            digests[asset["name"]] = (asset.get("digest") or "").removeprefix("sha256:")
        missing = [name for name in PLATFORMS + ["SHA256SUMS"] if name not in digests]
        record("release_has_every_asset", not missing, ", ".join(missing))
        sums = run(
            ["gh", "release", "download", args.tag, "--repo", args.repo, "-p", "SHA256SUMS", "-O", "-"]
        )
        entries: dict[str, str] = {}
        for line in sums.stdout.splitlines():
            parts = line.split()
            if len(parts) == 2:
                entries[parts[1]] = parts[0]
        record(
            "sha256sums_matches_api_digests",
            all(entries.get(name) == digest for name, digest in digests.items() if name != "SHA256SUMS"),
            ", ".join(
                name
                for name, digest in digests.items()
                if name != "SHA256SUMS" and entries.get(name) != digest
            ),
        )

    if args.tap:
        formula = args.tap / "Formula" / "baton.rb"
        text = formula.read_text() if formula.is_file() else ""
        record("tap_formula_exists", bool(text), str(formula))
        record(
            "tap_names_the_tag",
            f"download/{args.tag}/" in text,
            args.tag,
        )
        record(
            "tap_digests_match_release",
            bool(digests)
            and all(
                digest in text
                for name, digest in digests.items()
                if name in TAP_PLATFORMS and digest
            ),
            "",
        )

    if args.binary:
        version = run([str(args.binary), "--version"])
        expected = args.tag.removeprefix("v")
        record(
            "installed_version_matches",
            version.returncode == 0 and f"{expected} ({tag_commit[:40]})" in version.stdout,
            version.stdout.strip() or version.stderr.strip(),
        )

    failed = [check for check in checks if not check[1]]
    for name, passed, detail in checks:
        print(f"{'pass' if passed else 'FAIL'} {name}{' | ' + detail if detail and not passed else ''}")
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed for {args.tag}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
