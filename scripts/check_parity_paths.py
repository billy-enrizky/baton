#!/usr/bin/env python3
"""Verify the upstream and Baton paths cited by .agents/parity.md, and the status vocabulary."""

import argparse
import logging
import os
import re
import subprocess
import sys
from functools import lru_cache
from pathlib import Path


LOGGER = logging.getLogger("check_parity_paths")
UPSTREAM_ROW = re.compile(
    r"^\| (T3 Code|Orca|Codex) \|.*\| `([^`]+)` \| `origin/main` \| `([0-9a-f]{40})` \|$"
)
PATH_TOKEN = re.compile(r"`([^`]+)`")
COMMIT_TOKEN = re.compile(r"`([0-9a-f]{7,40})`")
RENAME_PAIR = re.compile(r"`([^`]+)`\s*\(now\s*`([^`]+)`\)")
BATON_PATH = re.compile(
    r"^(?:(?:src|tests|docs|scripts|ci|\.agents|\.github)/[\w./-]+|"
    r"Cargo\.toml|Cargo\.lock|README\.md|install\.sh|install\.ps1)$"
)
STATUSES = {
    "Equivalent",
    "Partial",
    "Missing",
    "Unmeasured",
    "Design decision",
    "N/A in a TUI",
}
REFRESH_HEADER = [
    "Source",
    "Commit",
    "Disposition",
    "Upstream evidence",
    "Baton evidence",
]
REFRESH_LABELS = {"T3": "T3 Code", "Orca": "Orca", "Codex": "Codex"}
REFRESH_VERDICTS = {
    "Equivalent",
    "Covered in another form",
    "Partial",
    "Missing",
    "Unmeasured",
    "Design decision",
    "N/A in a TUI",
}


def parse_table_cells(line: str) -> list[str]:
    stripped = line.strip()
    if stripped.startswith("|") and stripped.endswith("|"):
        stripped = stripped[1:-1]
    return [cell.strip() for cell in stripped.split("|")]


def parse_upstreams(document: Path) -> dict[str, tuple[Path, str]]:
    upstreams: dict[str, tuple[Path, str]] = {}
    for line in document.read_text().splitlines():
        match = UPSTREAM_ROW.match(line)
        if match:
            name, checkout, commit = match.groups()
            if checkout.startswith("$"):
                variable = checkout[1:]
                resolved = os.environ.get(variable)
                if not resolved:
                    raise ValueError(
                        f"missing checkout environment variable {variable}; "
                        "set it to the upstream repository path"
                    )
                upstreams[name] = (Path(resolved).expanduser(), commit)
            else:
                upstreams[name] = (Path(checkout).expanduser(), commit)
    missing = {"T3 Code", "Orca", "Codex"} - set(upstreams)
    if missing:
        raise ValueError(f"missing upstream rows: {sorted(missing)}")
    return upstreams


def table_kind(header: list[str]) -> str:
    if len(header) >= 2 and header[0] == "Capability" and header[1] == "Upstream evidence":
        return "capability"
    if len(header) >= 4 and header[:4] == REFRESH_HEADER[:4]:
        return "refresh"
    return "other"


def table_rows(document: Path):
    """Yield (line_number, kind, cells) for every row of every known table."""
    header = None
    kind = "other"
    for line_number, line in enumerate(document.read_text().splitlines(), 1):
        if not line.startswith("|"):
            header = None
            kind = "other"
            continue
        if line.startswith("|---"):
            continue
        cells = parse_table_cells(line)
        if header is None:
            header = cells
            kind = table_kind(header)
            continue
        yield line_number, kind, cells


def iter_broken_table_headers(document: Path):
    header = None
    for line_number, line in enumerate(document.read_text().splitlines(), 1):
        if not line.startswith("|"):
            header = None
            continue
        if line.startswith("|---"):
            continue
        cells = parse_table_cells(line)
        if header is None:
            header = cells
            kind = table_kind(cells)
            expected = 7 if kind == "capability" else 5 if kind == "refresh" else None
            if expected is not None and len(cells) != expected:
                yield line_number, kind, len(cells), expected
            continue


def upstream_evidence(kind: str, cells: list[str]) -> str | None:
    if kind == "capability" and len(cells) == 7:
        return cells[1]
    if kind == "refresh" and len(cells) == 5:
        return cells[3]
    return None


def baton_evidence(kind: str, cells: list[str]) -> str | None:
    if kind == "capability" and len(cells) == 7:
        return cells[3]
    if kind == "refresh" and len(cells) == 5:
        return cells[4]
    return None


def parse_evidence(evidence: str) -> tuple[list[str], dict[str, str]]:
    """The current paths in one evidence cell and the old-to-new rename aliases.

    A deleted upstream file is written as `old/path` (now `new/path`): the new
    path is cited for existence and the old path still counts for the commits
    that changed it before the deletion.
    """
    paths: list[str] = []
    renames: dict[str, str] = {}
    for group in evidence.split(";"):
        match = re.match(r"(T3|Orca|Codex):\s*(.*)", group.strip())
        if not match:
            continue
        body = match.group(2)
        renames.update(RENAME_PAIR.findall(body))
        for path in PATH_TOKEN.findall(body):
            if path in renames:
                continue
            paths.append(path)
    return paths, renames


def iter_evidence(document: Path):
    for line_number, kind, cells in table_rows(document):
        evidence = upstream_evidence(kind, cells)
        if evidence is None:
            continue
        for group in evidence.split(";"):
            match = re.match(r"(T3|Orca|Codex):\s*(.*)", group.strip())
            if not match:
                continue
            label = {"T3": "T3 Code", "Orca": "Orca", "Codex": "Codex"}[match.group(1)]
            for path in parse_evidence(match.group(0))[0]:
                yield line_number, label, path


def iter_baton_evidence(document: Path):
    for line_number, kind, cells in table_rows(document):
        evidence = baton_evidence(kind, cells)
        if evidence is None:
            continue
        for path in PATH_TOKEN.findall(evidence):
            if BATON_PATH.match(path):
                yield line_number, path


def iter_unprefixed_evidence(document: Path):
    for line_number, kind, cells in table_rows(document):
        evidence = upstream_evidence(kind, cells)
        if evidence is None:
            continue
        for group in evidence.split(";"):
            claim = group.strip()
            if re.match(r"(T3|Orca|Codex):", claim):
                continue
            has_upstream_path = any(
                UPSTREAM_PATH.match(path) for path in PATH_TOKEN.findall(claim)
            )
            if UPSTREAM_MENTION.match(claim) or has_upstream_path:
                yield line_number, claim


def iter_bad_upstream_evidence(document: Path):
    for line_number, kind, cells in table_rows(document):
        evidence = upstream_evidence(kind, cells)
        if evidence is None:
            continue
        for group in evidence.split(";"):
            claim = group.strip()
            match = re.match(r"(T3|Orca|Codex):\s*(.*)", claim)
            if not match:
                continue
            body = match.group(2)
            if not PATH_TOKEN.findall(body):
                yield line_number, claim, "no backticked path"
                continue
            unquoted = PATH_TOKEN.sub("", body)
            if re.search(r"(?:apps|packages|src|docs|codex-rs|mobile)/[\w./-]+", unquoted):
                yield line_number, claim, "unquoted path"


DELIVERY_ROW = re.compile(r"^\| (D[0-9]+[a-z]?) \|")
PLAN_CODE = re.compile(r"\bD[0-9]+[a-z]?\b")
UPSTREAM_MENTION = re.compile(r"^(T3 Code|T3|Orca|Codex)\b")
UPSTREAM_PATH = re.compile(
    r"^(?:(?:apps|packages|src|docs|codex-rs|mobile)/|[\w.-]+\.(?:json|ts|tsx|md|mjs|toml)$)"
)


def iter_plan_codes(document: Path):
    for line_number, kind, cells in table_rows(document):
        if kind != "capability" or len(cells) != 7:
            continue
        for code in PLAN_CODE.findall(cells[6]):
            yield line_number, code


def delivery_codes(document: Path) -> set[str]:
    codes = set()
    for line in document.read_text().splitlines():
        match = DELIVERY_ROW.match(line)
        if match:
            codes.add(match.group(1))
    return codes


def refresh_verdict(disposition: str) -> str:
    for verdict in sorted(REFRESH_VERDICTS, key=len, reverse=True):
        if disposition.startswith(verdict + ":"):
            return verdict
    return disposition.split(":", 1)[0].strip()


def iter_statuses(document: Path):
    for line_number, kind, cells in table_rows(document):
        if kind == "capability" and len(cells) == 7:
            status = cells[2]
        elif kind == "refresh" and len(cells) == 5:
            status = refresh_verdict(cells[2])
        else:
            continue
        if status:
            yield line_number, kind, status


def iter_broken_capability_rows(document: Path):
    for line_number, kind, cells in table_rows(document):
        if kind == "capability" and len(cells) != 7:
            yield line_number, len(cells)


def iter_broken_refresh_rows(document: Path):
    for line_number, kind, cells in table_rows(document):
        if kind == "refresh" and len(cells) != 5:
            yield line_number, len(cells)


DISPOSITION_TEXT = re.compile(
    r"^(?:Equivalent|Covered in another form|Partial|Missing|Unmeasured|Design decision|N/A in a TUI):\s+\S"
)
NAMED_TEST = re.compile(r"`([A-Za-z0-9_:]+)`")


def strip_rust_noncode(source: str) -> str:
    out: list[str] = []
    index = 0
    length = len(source)
    while index < length:
        if source.startswith("//", index):
            newline = source.find("\n", index + 2)
            if newline == -1:
                break
            out.append("\n")
            index = newline + 1
        elif source.startswith("/*", index):
            depth = 1
            index += 2
            while index < length and depth:
                if source.startswith("/*", index):
                    depth += 1
                    index += 2
                elif source.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    if source[index] == "\n":
                        out.append("\n")
                    index += 1
        elif source[index] == "r" and index + 1 < length and source[index + 1] in '#"':
            cursor = index + 1
            hashes = 0
            while cursor < length and source[cursor] == "#":
                hashes += 1
                cursor += 1
            if cursor < length and source[cursor] == '"':
                cursor += 1
                terminator = '"' + "#" * hashes
                end = source.find(terminator, cursor)
                if end == -1:
                    break
                for character in source[cursor:end]:
                    if character == "\n":
                        out.append("\n")
                index = end + len(terminator)
            else:
                out.append(source[index])
                index += 1
        elif source[index] == '"':
            index += 1
            while index < length:
                if source[index] == "\\":
                    index += 2
                elif source[index] == '"':
                    index += 1
                    break
                else:
                    if source[index] == "\n":
                        out.append("\n")
                    index += 1
        elif source[index] == "'":
            cursor = index + 1
            if cursor < length and source[cursor] == "\\":
                cursor += 2
            else:
                cursor += 1
            if cursor < length and source[cursor] == "'":
                index = cursor + 1
            else:
                out.append("'")
                index += 1
        else:
            out.append(source[index])
            index += 1
    return "".join(out)


DECLARED_TEST = re.compile(
    r"#\[(?:tokio::)?test(?:\([^\]]*\))?\](?:\s*#\[[^\]]*\])*\s*(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)"
)


def refresh_row_problem(cells: list[str], repo: Path) -> str | None:
    source = cells[0]
    if source not in REFRESH_LABELS:
        return f"unknown source {source!r}"
    commit_cell = cells[1]
    if not COMMIT_TOKEN.findall(commit_cell):
        return "has no commit"
    leftover = re.sub(r"[,\s]+", "", COMMIT_TOKEN.sub("", commit_cell))
    if leftover:
        return f"has text outside commit tokens: {leftover!r}"
    if not DISPOSITION_TEXT.match(cells[2]):
        return f"has an unrecognized disposition: {cells[2]!r}"
    upstream = cells[3]
    if not PATH_TOKEN.findall(upstream):
        return "has no upstream path"
    for group in upstream.split(";"):
        claim = group.strip()
        match = re.match(r"(T3|Orca|Codex):", claim)
        if not match:
            return f"has unprefixed upstream evidence: {claim!r}"
        if REFRESH_LABELS[match.group(1)] != REFRESH_LABELS[source]:
            return f"cites a different source: {claim!r}"
    if not any(BATON_PATH.match(path) for path in PATH_TOKEN.findall(cells[4])):
        return "has no Baton path"
    if cells[2].startswith("Equivalent:"):
        declared = set()
        root = repo.resolve()
        for path in PATH_TOKEN.findall(cells[4]):
            if not path.endswith(".rs") or not BATON_PATH.match(path):
                continue
            source = (repo / path).resolve()
            if root not in source.parents or not source.is_file():
                continue
            declared.update(DECLARED_TEST.findall(strip_rust_noncode(source.read_text(errors="replace"))))
        if not any(token.split("::")[-1] in declared for token in NAMED_TEST.findall(cells[4])):
            return "is Equivalent without a declared test"
    return None


def iter_refresh_row_problems(document: Path, repo: Path):
    for line_number, kind, cells in table_rows(document):
        if kind != "refresh" or len(cells) != 5:
            continue
        problem = refresh_row_problem(cells, repo)
        if problem:
            yield line_number, problem


def refresh_row_paths(cells: list[str]) -> list[str]:
    return parse_evidence(cells[3])[0]


def iter_refresh_rows(document: Path):
    """Yield (line_number, label, commits, cited paths, rename aliases) per refresh row."""
    for line_number, kind, cells in table_rows(document):
        if kind != "refresh" or len(cells) != 5:
            continue
        label = REFRESH_LABELS.get(cells[0])
        if label is None:
            continue
        paths, renames = parse_evidence(cells[3])
        yield line_number, label, COMMIT_TOKEN.findall(cells[1]), paths, renames


def git(checkout: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", "-C", str(checkout), *args],
        capture_output=True,
        text=True,
        check=False,
    )


@lru_cache(maxsize=None)
def exists(checkout: Path, commit: str, path: str) -> bool:
    return git(checkout, "cat-file", "-e", f"{commit}:{path}").returncode == 0


@lru_cache(maxsize=None)
def history(checkout: Path, pin: str, path: str) -> frozenset[str]:
    followed = git(
        checkout, "log", pin, "--format=%H", "--follow", "--", path
    ).stdout.splitlines()
    complete = git(
        checkout, "log", pin, "--format=%H", "--full-history", "--", path
    ).stdout.splitlines()
    return frozenset(followed) | frozenset(complete)


def commit_problem(checkout: Path, pin: str, commit: str, paths: list[str]) -> str | None:
    full = resolve_commit(checkout, commit)
    if full is None:
        return "does not resolve in the checkout"
    shallow = git(checkout, "rev-parse", "--git-path", "shallow")
    shallow_path = Path(shallow.stdout.strip()) if shallow.returncode == 0 else None
    if shallow_path is not None:
        if not shallow_path.is_absolute():
            shallow_path = checkout / shallow_path
        if shallow_path.exists():
            boundaries = {
                line.strip() for line in shallow_path.read_text().splitlines() if line.strip()
            }
            if full in boundaries:
                return "is the shallow boundary; deepen the checkout"
    if git(checkout, "merge-base", "--is-ancestor", full, pin).returncode != 0:
        return f"is not an ancestor of the pin"
    if not paths:
        return "has no cited upstream path"
    if not any(full in history(checkout, pin, path) for path in paths):
        return "changed none of the cited upstream paths"
    return None


@lru_cache(maxsize=None)
def resolve_commit(checkout: Path, commit: str) -> str | None:
    resolved = git(checkout, "rev-parse", "--verify", f"{commit}^{{commit}}")
    if resolved.returncode != 0:
        return None
    return resolved.stdout.strip()


def path_problem(
    checkout: Path,
    pin: str,
    commits: list[str],
    paths: list[str],
    renames: dict[str, str] | None = None,
) -> str | None:
    fulls = {full for commit in commits if (full := resolve_commit(checkout, commit))}
    renamed = renames or {}
    for path in paths:
        changed = history(checkout, pin, path)
        for old, new in renamed.items():
            if new == path:
                changed = changed | history(checkout, pin, old)
        if not (changed & fulls):
            return f"cited path {path} was changed by none of the listed commits"
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--document", type=Path, default=Path(".agents/parity.md"))
    parser.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()

    logging.basicConfig(
        level=logging.INFO if args.verbose else logging.WARNING, format="%(message)s"
    )
    try:
        upstreams = parse_upstreams(args.document)
    except (OSError, ValueError) as error:
        LOGGER.error("%s", error)
        return 2

    checked = 0
    missing: list[tuple[int, str, str]] = []
    for line_number, label, path in iter_evidence(args.document):
        checkout, commit = upstreams[label]
        checked += 1
        if not exists(checkout, commit, path):
            missing.append((line_number, label, path))
        elif args.verbose:
            LOGGER.info("ok %s %s", label, path)

    for line_number, label, path in missing:
        LOGGER.error("%s:%s missing %s path %s", args.document, line_number, label, path)

    unprefixed = list(iter_unprefixed_evidence(args.document))
    for line_number, claim in unprefixed:
        LOGGER.error(
            "%s:%s upstream evidence needs a T3:, Orca:, or Codex: prefix: %s",
            args.document,
            line_number,
            claim,
        )

    bad_upstream = list(iter_bad_upstream_evidence(args.document))
    for line_number, claim, reason in bad_upstream:
        LOGGER.error(
            "%s:%s upstream evidence has %s: %s",
            args.document,
            line_number,
            reason,
            claim,
        )

    baton_checked = 0
    baton_missing: list[tuple[int, str]] = []
    for line_number, path in iter_baton_evidence(args.document):
        baton_checked += 1
        if not (args.repo / path).exists():
            baton_missing.append((line_number, path))
        elif args.verbose:
            LOGGER.info("ok baton %s", path)

    for line_number, path in baton_missing:
        LOGGER.error("%s:%s missing Baton path %s", args.document, line_number, path)

    refresh_commits = 0
    bad_commits: list[tuple[int, str, str, str]] = []
    bad_paths: list[tuple[int, str]] = []
    for line_number, label, commits, paths, renames in iter_refresh_rows(args.document):
        checkout, pin = upstreams[label]
        refresh_commits += len(commits)
        for commit in commits:
            problem = commit_problem(checkout, pin, commit, paths + list(renames))
            if problem:
                bad_commits.append((line_number, label, commit, problem))
        problem = path_problem(checkout, pin, commits, paths, renames)
        if problem:
            bad_paths.append((line_number, problem))

    for line_number, label, commit, problem in bad_commits:
        LOGGER.error(
            "%s:%s %s commit %s %s", args.document, line_number, label, commit, problem
        )
    for line_number, problem in bad_paths:
        LOGGER.error("%s:%s %s", args.document, line_number, problem)

    defined = delivery_codes(args.document)
    plan_refs = list(iter_plan_codes(args.document))
    bad_code: list[tuple[int, str]] = []
    for line_number, code in plan_refs:
        if code not in defined:
            bad_code.append((line_number, code))

    for line_number, code in bad_code:
        LOGGER.error(
            "%s:%s Plan references undefined slice %s", args.document, line_number, code
        )

    statuses = list(iter_statuses(args.document))
    bad_status: list[tuple[int, str]] = []
    for line_number, kind, status in statuses:
        vocabulary = STATUSES if kind == "capability" else REFRESH_VERDICTS
        if status not in vocabulary:
            bad_status.append((line_number, status))

    for line_number, status in bad_status:
        LOGGER.error("%s:%s unknown status %s", args.document, line_number, status)

    broken_headers = list(iter_broken_table_headers(args.document))
    for line_number, kind, cell_count, expected in broken_headers:
        LOGGER.error(
            "%s:%s %s header has %s cells, expected %s",
            args.document,
            line_number,
            kind,
            cell_count,
            expected,
        )
    if refresh_commits == 0:
        LOGGER.error("%s has no recognized refresh rows; check the table header", args.document)

    broken_rows = list(iter_broken_capability_rows(args.document))
    for line_number, cell_count in broken_rows:
        LOGGER.error(
            "%s:%s capability row has %s cells, expected 7",
            args.document,
            line_number,
            cell_count,
        )

    bad_refresh_rows = list(iter_refresh_row_problems(args.document, args.repo))
    for line_number, problem in bad_refresh_rows:
        LOGGER.error("%s:%s refresh row %s", args.document, line_number, problem)

    broken_refresh = list(iter_broken_refresh_rows(args.document))
    for line_number, cell_count in broken_refresh:
        LOGGER.error(
            "%s:%s refresh row has %s cells, expected 5",
            args.document,
            line_number,
            cell_count,
        )

    LOGGER.warning(
        "checked %s upstream paths, %s Baton paths, %s statuses, %s plan references, "
        "%s refresh commits; %s missing, %s unprefixed, %s bad upstream, %s bad commits, "
        "%s bad paths, %s bad refresh rows, %s broken rows, %s broken refresh rows, "
        "%s unknown statuses, %s undefined slices",
        checked,
        baton_checked,
        len(statuses),
        len(plan_refs),
        refresh_commits,
        len(missing) + len(baton_missing),
        len(unprefixed),
        len(bad_upstream),
        len(bad_commits),
        len(bad_paths),
        len(bad_refresh_rows),
        len(broken_rows),
        len(broken_refresh),
        len(bad_status),
        len(bad_code),
    )
    return (
        0
        if not (
            missing
            or baton_missing
            or unprefixed
            or bad_upstream
            or bad_commits
            or bad_paths
            or bad_refresh_rows
            or broken_rows
            or broken_refresh
            or bad_status
            or broken_headers
            or refresh_commits == 0
            or bad_code
        )
        else 1
    )


if __name__ == "__main__":
    sys.exit(main())
