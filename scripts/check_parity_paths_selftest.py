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


def make_repo(root: Path) -> tuple[str, str, str, str]:
    """Commits: add other.md, add and rename old.md, then add, change, and delete gone.md."""
    root.mkdir()
    git(root, "init", "-q", "-b", "main")
    git(root, "config", "user.email", "ci@example.invalid")
    git(root, "config", "user.name", "ci")
    (root / "docs").mkdir()
    (root / "docs" / "other.md").write_text("other\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "other")
    first = git(root, "rev-parse", "HEAD")
    (root / "docs" / "old.md").write_text("old\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "old")
    added = git(root, "rev-parse", "HEAD")
    git(root, "mv", "docs/old.md", "docs/new.md")
    git(root, "commit", "-qm", "rename")
    (root / "docs" / "gone.md").write_text("gone\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "gone")
    (root / "docs" / "gone.md").write_text("gone again\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "change gone")
    changed_gone = git(root, "rev-parse", "HEAD")
    git(root, "rm", "-q", "docs/gone.md")
    git(root, "commit", "-qm", "delete gone")
    return first, added, changed_gone, git(root, "rev-parse", "HEAD")


def side_commit(root: Path) -> str:
    git(root, "switch", "-q", "-c", "side")
    (root / "docs" / "side.md").write_text("side\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "side")
    sha = git(root, "rev-parse", "HEAD")
    git(root, "switch", "-q", "main")
    return sha


def row(
    source: str = "T3",
    commit: str = "",
    disposition: str = "Equivalent: fixture.",
    upstream: str = "T3: `docs/other.md`",
    baton: str = "`src/lib.rs` `tests::fixture_test`",
) -> str:
    return f"| {source} | {commit} | {disposition} | {upstream} | {baton} |"


def merge_repo(root: Path) -> str:
    root.mkdir()
    git(root, "init", "-q", "-b", "main")
    git(root, "config", "user.email", "ci@example.invalid")
    git(root, "config", "user.name", "ci")
    (root / "docs").mkdir()
    (root / "docs" / "other.md").write_text("base\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "base")
    git(root, "switch", "-q", "-c", "side")
    (root / "docs" / "other.md").write_text("side\n")
    git(root, "commit", "-qam", "side")
    git(root, "switch", "-q", "main")
    (root / "docs" / "other.md").write_text("main\n")
    git(root, "commit", "-qam", "main")
    subprocess.run(
        ["git", "-C", str(root), "merge", "--no-ff", "side", "-m", "merge"],
        capture_output=True,
        check=False,
    )
    (root / "docs" / "other.md").write_text("merged\n")
    git(root, "add", "-A")
    git(root, "commit", "-qm", "merge")
    return git(root, "rev-parse", "HEAD")


def document(pins: tuple[str, str, str], refresh_row: str) -> str:
    return f"""# Parity fixture

| Repository | URL | Checkout | Ref | Commit |
|---|---|---|---|---|
| T3 Code | `https://example.test/t3` | `$T3_CHECKOUT` | `origin/main` | `{pins[0]}` |
| Orca | `https://example.test/orca` | `$ORCA_CHECKOUT` | `origin/main` | `{pins[1]}` |
| Codex | `https://example.test/codex` | `$CODEX_CHECKOUT` | `origin/main` | `{pins[2]}` |

| Source | Commit | Disposition | Upstream evidence | Baton evidence |
|---|---|---|---|---|
{refresh_row}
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
        first, added, changed_gone, tip = make_repo(t3)
        side = side_commit(t3)
        pins = (tip, make_repo(root / "orca")[2], make_repo(root / "codex")[2])
        repo = root / "baton"
        (repo / "src").mkdir(parents=True)
        (repo / "src" / "lib.rs").write_text("fn fixture_helper() {}\n\n#[test]\n// fixture comment between the attribute and the declaration\nfn fixture_test() {}\n")
        (repo / "src" / "commented.rs").write_text('/* #[test]\nfn commented_test() {} */\nconst S: &str = "#[test] fn string_test() {}";\n')
        env = {
            **os.environ,
            "T3_CHECKOUT": str(t3),
            "ORCA_CHECKOUT": str(root / "orca"),
            "CODEX_CHECKOUT": str(root / "codex"),
        }
        cases = [
            ("valid", row(commit=f"`{first[:10]}`"), 0, "0 bad refresh rows"),
            (
                "rename membership",
                row(commit=f"`{added[:10]}`", upstream="T3: `docs/new.md`"),
                0,
                "0 bad commits",
            ),
            (
                "deleted path alias",
                row(
                    commit=f"`{changed_gone[:10]}`",
                    upstream="T3: `docs/gone.md` (now `docs/new.md`)",
                ),
                0,
                "0 bad commits",
            ),
            (
                "deleted path without alias",
                row(commit=f"`{changed_gone[:10]}`", upstream="T3: `docs/new.md`"),
                1,
                "changed none of the cited upstream paths",
            ),
            (
                "missing upstream",
                row(commit=f"`{first[:10]}`", upstream="T3: `docs/missing.md`"),
                1,
                "missing T3 Code path docs/missing.md",
            ),
            (
                "missing baton",
                row(commit=f"`{first[:10]}`", baton="`src/missing.rs`"),
                1,
                "missing Baton path src/missing.rs",
            ),
            (
                "unprefixed upstream",
                row(commit=f"`{first[:10]}`", upstream="`docs/other.md`"),
                1,
                "needs a T3:, Orca:, or Codex: prefix",
            ),
            (
                "no backticked upstream path",
                row(commit=f"`{first[:10]}`", upstream="T3: docs/other.md"),
                1,
                "no backticked path",
            ),
            (
                "unquoted upstream",
                row(
                    commit=f"`{first[:10]}`",
                    upstream="T3: `docs/other.md`, docs/more.md",
                ),
                1,
                "unquoted path",
            ),
            (
                "unknown commit",
                row(commit="`deadbeef01`"),
                1,
                "does not resolve in the checkout",
            ),
            (
                "commit not an ancestor",
                row(commit=f"`{side[:10]}`"),
                1,
                "is not an ancestor of the pin",
            ),
            (
                "unchanged path",
                row(commit=f"`{tip[:10]}`"),
                1,
                "changed none of the cited upstream paths",
            ),
            (
                "multi-commit unchanged",
                row(commit=f"`{first[:10]}`, `{tip[:10]}`"),
                1,
                "changed none of the cited upstream paths",
            ),
            (
                "no commit token",
                row(commit="none"),
                1,
                "has no commit",
            ),
            (
                "uppercase commit",
                row(commit=f"`{tip[:9]}A`"),
                1,
                "has no commit",
            ),
            (
                "unknown source",
                row(source="T9", commit=f"`{first[:10]}`"),
                1,
                "unknown source 'T9'",
            ),
            (
                "bare disposition",
                row(commit=f"`{first[:10]}`", disposition="Equivalent"),
                1,
                "has an unrecognized disposition",
            ),
            (
                "bare na disposition",
                row(commit=f"`{first[:10]}`", disposition="N/A: fixture."),
                1,
                "has an unrecognized disposition",
            ),
            (
                "no baton path",
                row(commit=f"`{first[:10]}`", baton="see code"),
                1,
                "has no Baton path",
            ),
            (
                "equivalent without a test",
                row(commit=f"`{first[:10]}`", baton="`src/lib.rs`"),
                1,
                "is Equivalent without a declared test",
            ),
            (
                "equivalent with a helper name",
                row(commit=f"`{first[:10]}`", baton="`src/lib.rs` `fixture_helper`"),
                1,
                "is Equivalent without a declared test",
            ),
            (
                "equivalent with a commented-out test",
                row(commit=f"`{first[:10]}`", baton="`src/commented.rs` `commented_test`"),
                1,
                "is Equivalent without a declared test",
            ),
            (
                "equivalent with a test name in a string",
                row(commit=f"`{first[:10]}`", baton="`src/commented.rs` `string_test`"),
                1,
                "is Equivalent without a declared test",
            ),
            (
                "wrong upstream source",
                row(commit=f"`{first[:10]}`", upstream="Orca: `docs/other.md`"),
                1,
                "cites a different source",
            ),
            (
                "malformed refresh row",
                f"| T3 | `{first[:10]}` | Equivalent: fixture. | T3: `docs/other.md` |",
                1,
                "refresh row has 4 cells, expected 5",
            ),
            (
                "short refresh row",
                "| T3 |",
                1,
                "refresh row has 1 cells, expected 5",
            ),
            (
                "two-cell refresh row",
                "| T3 | `x` |",
                1,
                "refresh row has 2 cells, expected 5",
            ),
            (
                "path changed by no commit",
                row(
                    commit=f"`{first[:10]}`",
                    upstream="T3: `docs/other.md`, `docs/new.md`",
                ),
                1,
                "cited path docs/new.md was changed by none of the listed commits",
            ),
        ]
        scenario_count = 0
        for name, refresh_row, expected, needle in cases:
            scenario_count += 1
            path = root / f"{name.replace(' ', '-')}.md"
            path.write_text(document(pins, refresh_row))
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

        shallow = root / "shallow"
        subprocess.check_call(
            ["git", "clone", "-q", "--depth=1", f"file://{t3}", str(shallow)]
        )
        shallow_pin = git(shallow, "rev-parse", "HEAD")
        shallow_pins = (shallow_pin, pins[1], pins[2])
        shallow_env = {**env, "T3_CHECKOUT": str(shallow)}
        path = root / "shallow-boundary.md"
        path.write_text(
            document(
                shallow_pins,
                row(commit=f"`{shallow_pin[:10]}`", upstream="T3: `docs/new.md`"),
            )
        )
        result = check(path, repo, shallow_env)
        if result.returncode != 1 or "is the shallow boundary" not in result.stderr:
            print(f"shallow boundary: {result.stderr}", file=sys.stderr)
            return 1
        scenario_count += 1
        capability = root / "capability.md"
        placeholder = "| T3 | `x` | Equivalent: fixture. | T3: `docs/other.md` | `src/lib.rs` |"
        capability.write_text(
            document(pins, placeholder)
            .replace(
                "| Source | Commit | Disposition | Upstream evidence | Baton evidence |\n"
                "|---|---|---|---|---|",
                "| Capability | Upstream evidence | Baton status | Evidence | Terminal decision "
                "| First slice | Plan |\n|---|---|---|---|---|---|---|",
            )
            .replace(
                placeholder,
                "| Capability | T3: `docs/other.md` | Equivalent | `src/lib.rs` | None. | D9a |",
            )
        )
        result = check(capability, repo, env)
        if result.returncode != 1:
            print(f"malformed capability exit {result.returncode}: {result.stderr}", file=sys.stderr)
            return 1
        if "capability row has 6 cells, expected 7" not in result.stderr:
            print(f"malformed capability: {result.stderr}", file=sys.stderr)
            return 1
        scenario_count += 1

        bad_header = root / "bad-header.md"
        bad_header.write_text(
            document(pins, placeholder)
            .replace(
                "| Source | Commit | Disposition | Upstream evidence | Baton evidence |\n"
                "|---|---|---|---|---|",
                "| Capability | Upstream evidence | Baton status | Evidence | Terminal decision "
                "| First slice |\n|---|---|---|---|---|---|",
            )
            .replace(
                placeholder,
                "| Capability | T3: `docs/other.md` | Equivalent | `src/missing.rs` | None. | - | - |",
            )
        )
        result = check(bad_header, repo, env)
        if result.returncode != 1:
            print(f"bad header exit {result.returncode}: {result.stderr}", file=sys.stderr)
            return 1
        if "capability header has 6 cells, expected 7" not in result.stderr:
            print(f"bad header: {result.stderr}", file=sys.stderr)
            return 1
        if "missing Baton path src/missing.rs" not in result.stderr:
            print(f"bad header data row was skipped: {result.stderr}", file=sys.stderr)
            return 1
        scenario_count += 1

        bad_status = root / "bad-status.md"
        bad_status.write_text(
            document(pins, placeholder)
            .replace(
                "| Source | Commit | Disposition | Upstream evidence | Baton evidence |\n"
                "|---|---|---|---|---|",
                "| Capability | Upstream evidence | Baton status | Evidence | Terminal decision "
                "| First slice | Plan |\n|---|---|---|---|---|---|---|",
            )
            .replace(
                placeholder,
                "| Capability | T3: `docs/other.md` | Covered in another form | `src/lib.rs` "
                "| None. | - | - |",
            )
        )
        result = check(bad_status, repo, env)
        if result.returncode != 1 or "unknown status Covered in another form" not in result.stderr:
            print(f"bad capability status: {result.stderr}", file=sys.stderr)
            return 1
        scenario_count += 1

        merge_root = root / "merge"
        merge_tip = merge_repo(merge_root)
        merge_pins = (merge_tip, pins[1], pins[2])
        merge_env = {**env, "T3_CHECKOUT": str(merge_root)}
        merge_doc = root / "merge-row.md"
        merge_doc.write_text(
            document(
                merge_pins,
                row(commit=f"`{merge_tip[:10]}`", upstream="T3: `docs/other.md`"),
            )
        )
        result = check(merge_doc, repo, merge_env)
        if result.returncode != 0 or "0 bad commits" not in result.stderr:
            print(f"merge commit: {result.stderr}", file=sys.stderr)
            return 1
        scenario_count += 1
    print(f"parity checker selftest passed ({scenario_count} scenarios)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
