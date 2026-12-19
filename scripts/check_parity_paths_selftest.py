#!/usr/bin/env python3
"""Self-test for the parity path checker's refresh-row validation."""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
from pathlib import Path

CHECKER = Path(__file__).resolve().with_name("check_parity_paths.py")


def git(root: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "-C", str(root), *args], text=True
    ).strip()


def make_repo(root: Path) -> tuple[str, str]:
    """A repo with two commits: one adds docs/other.md, the tip adds docs/file.md."""
    root.mkdir()
    git(root, "init", "-q", "-b", "main")
    git(root, "config", "user.email", "ci@example.invalid")
    git(root, "config", "user.name", "ci")
    (root / "docs").mkdir()
    (root / "docs" / "other.md").write_text("other\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "first")
    (root / "docs" / "file.md").write_text("x\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "second")
    return git(root, "rev-parse", "HEAD~1"), git(root, "rev-parse", "HEAD")


def side_commit(root: Path) -> str:
    git(root, "switch", "-q", "-c", "side")
    (root / "docs" / "side.md").write_text("side\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "side")
    sha = git(root, "rev-parse", "HEAD")
    git(root, "switch", "-q", "main")
    return sha


def document(pins: tuple[str, str, str], commit: str, upstream: str, baton: str, cells: int = 5) -> str:
    row = f"| T3 | `{commit[:10]}` | Equivalent: fixture. | {upstream} | {baton} |"
    if cells == 4:
        row = f"| T3 | `{commit[:10]}` | Equivalent: fixture. | {upstream} |"
    return f"""# Parity fixture

| Repository | URL | Checkout | Ref | Commit |
|---|---|---|---|---|
| T3 Code | `https://example.test/t3` | `$T3_CHECKOUT` | `origin/main` | `{pins[0]}` |
| Orca | `https://example.test/orca` | `$ORCA_CHECKOUT` | `origin/main` | `{pins[1]}` |
| Codex | `https://example.test/codex` | `$CODEX_CHECKOUT` | `origin/main` | `{pins[2]}` |

| Source | Commit | Disposition | Upstream evidence | Baton evidence |
|---|---|---|---|---|
{row}
"""


def check(document_path: Path, repo: Path, env: dict[str, str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECKER), "--document", str(document_path), "--repo", str(repo)],
        env=env,
        capture_output=True,
        text=True,
    )


def main() -> int:
    with tempfile.TemporaryDirectory(prefix="parity-selftest-") as temp:
        root = Path(temp)
        t3 = root / "t3"
        first, tip = make_repo(t3)
        side = side_commit(t3)
        pins = (tip, make_repo(root / "orca")[1], make_repo(root / "codex")[1])
        repo = root / "baton"
        (repo / "src").mkdir(parents=True)
        (repo / "src" / "lib.rs").write_text("x\n")
        env = {
            **os.environ,
            "T3_CHECKOUT": str(t3),
            "ORCA_CHECKOUT": str(root / "orca"),
            "CODEX_CHECKOUT": str(root / "codex"),
        }
        cases = [
            ("valid", tip, "T3: `docs/file.md`", "`src/lib.rs`", 5, 0, "0 bad commits"),
            (
                "missing upstream",
                tip,
                "T3: `docs/missing.md`",
                "`src/lib.rs`",
                5,
                1,
                "missing T3 Code path docs/missing.md",
            ),
            (
                "missing baton",
                tip,
                "T3: `docs/file.md`",
                "`src/missing.rs`",
                5,
                1,
                "missing Baton path src/missing.rs",
            ),
            (
                "unprefixed upstream",
                tip,
                "`docs/file.md`",
                "`src/lib.rs`",
                5,
                1,
                "needs a T3:, Orca:, or Codex: prefix",
            ),
            (
                "no backticked upstream path",
                tip,
                "T3: docs/file.md",
                "`src/lib.rs`",
                5,
                1,
                "no backticked path",
            ),
            (
                "unquoted upstream",
                tip,
                "T3: `docs/file.md`, docs/more.md",
                "`src/lib.rs`",
                5,
                1,
                "unquoted path",
            ),
            (
                "unknown commit",
                "deadbeef01",
                "T3: `docs/file.md`",
                "`src/lib.rs`",
                5,
                1,
                "does not resolve in the checkout",
            ),
            (
                "commit not an ancestor",
                side,
                "T3: `docs/file.md`",
                "`src/lib.rs`",
                5,
                1,
                "is not an ancestor of the pin",
            ),
            (
                "unchanged path",
                tip,
                "T3: `docs/other.md`",
                "`src/lib.rs`",
                5,
                1,
                "changed none of the cited upstream paths",
            ),
            (
                "malformed refresh row",
                tip,
                "T3: `docs/file.md`",
                "`src/lib.rs`",
                4,
                1,
                "refresh row has 4 cells, expected 5",
            ),
        ]
        for name, commit, upstream, baton, cells, expected, needle in cases:
            path = root / f"{name.replace(' ', '-')}.md"
            path.write_text(document(pins, commit, upstream, baton, cells))
            result = check(path, repo, env)
            if result.returncode != expected:
                print(
                    f"{name}: exit {result.returncode}, expected {expected}\n{result.stderr}",
                    file=sys.stderr,
                )
                return 1
            if needle not in result.stderr:
                print(f"{name}: stderr lacks {needle!r}\n{result.stderr}", file=sys.stderr)
                return 1
        assert first == git(t3, "rev-parse", "HEAD~1")
    print("parity checker selftest passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
