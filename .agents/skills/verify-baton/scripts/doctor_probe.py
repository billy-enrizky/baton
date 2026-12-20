#!/usr/bin/env python3
"""Prove `/doctor` reports each harness version and its update path in the TUI.

The probe builds a fake PATH with one harness per install style: a Homebrew
Cellar checkout, a scoped npm package, and a standalone binary that updates
itself. It opens `/doctor`, checks the report appears without freezing the
composer, then opens `/doctor codex` and checks the focused view. No network
and no real harness is touched.
"""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

CODEX = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'codex-cli 8.8.8'; exit 0; fi\nexit 0\n"
CLAUDE = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '2.1.999 (Claude Code)'; exit 0; fi\nexit 0\n"
GROK = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'grok 9.9.9'; exit 0; fi\nexit 0\n"
OPENCODE = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '9.9.9-probe'; exit 0; fi\nexit 0\n"


def write_executable(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body)
    path.chmod(0o755)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=60)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-doctor-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"doctor-probe-{unique_suffix()}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("doctor probe\n")

    # Homebrew installs into a Cellar tree; the PATH entry is a symlink.
    write_executable(root / "Cellar/grok/9.9.9/bin/grok", GROK)
    (fake_bin / "grok").symlink_to(root / "Cellar/grok/9.9.9/bin/grok")
    # A scoped npm package carries its name in package.json.
    package = root / "lib/node_modules/@probe/codex"
    codex_bin = package / "bin/codex"
    write_executable(codex_bin, CODEX)
    (package / "package.json").write_text('{"name":"@probe/codex","version":"8.8.8"}\n')
    (fake_bin / "codex").symlink_to(codex_bin)
    # The update command runs this npm, which records its argv and installs the
    # next version at the same path.
    npm_log = root / "npm.log"
    upgraded = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'codex-cli 9.9.9'; exit 0; fi\nexit 0\n"
    write_executable(
        fake_bin / "npm",
        "#!/bin/sh\n"
        f"echo \"$@\" >> {shlex.quote(str(npm_log))}\n"
        "if [ \"$1\" = \"view\" ]; then echo '9.9.9'; exit 0; fi\n"
        f"cat > {shlex.quote(str(codex_bin))} <<'EOF'\n{upgraded}EOF\n"
        f"chmod +x {shlex.quote(str(codex_bin))}\n"
        "echo 'added 1 package'\n",
    )
    # A Homebrew query for the latest formula version.
    write_executable(
        fake_bin / "brew",
        "#!/bin/sh\n"
        "if [ \"$1\" = \"info\" ]; then\n"
        "  echo '{\"formulae\":[{\"versions\":{\"stable\":\"9.9.9\"}}]}'\n"
        "  exit 0\n"
        "fi\n"
        "exit 0\n",
    )
    # A standalone binary that updates itself, and one Baton cannot classify.
    write_executable(fake_bin / "claude", CLAUDE)
    write_executable(fake_bin / "opencode", OPENCODE)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary), "--yolo", "-C", str(repo)], os.environ)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def wait_for(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                return True
            time.sleep(0.002)
        return False

    def type_command(command: str) -> None:
        for character in command:
            os.write(master, character.encode())
            time.sleep(0.002)
        os.write(master, b"\r")

    def wait_for_all(needles: list[str], timeout: float) -> list[str]:
        """Wait until every row is on screen, not just the first one.

        A slow frame can paint the report header before its rows land, so
        asserting straight after the header reads a partial frame.
        """
        deadline = time.time() + timeout
        missing = needles
        while True:
            data = read_available(master)
            if data:
                transcript.extend(data)
            screen_text = read_screen()
            missing = [needle for needle in needles if needle not in screen_text]
            if not missing or time.time() >= deadline:
                return missing
            time.sleep(0.002)

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        type_command("/doctor")
        opened = time.time()
        if not wait_for("checking harness versions...", 2.0):
            raise RuntimeError("/doctor did not open before the probe ran")
        if not wait_for("updates:", args.timeout):
            raise RuntimeError("the doctor report never finished")
        expected = [
            "codex: version=8.8.8 | npm | npm install -g @probe/codex@latest",
            "grok: version=9.9.9 | homebrew | brew upgrade grok",
            "claude: version=2.1.999 | self-update",
            "opencode: version=9.9.9-probe | unknown",
        ]
        missing = wait_for_all(expected, args.timeout)
        report_ms = int((time.time() - opened) * 1000)
        report = read_screen()
        (evidence / "doctor-report.txt").write_text(report + "\n")
        if missing:
            raise RuntimeError(f"the doctor report is missing: {missing}")
        os.write(master, b"l")
        if not wait_for("latest releases checked", args.timeout):
            raise RuntimeError("l did not finish the latest check")
        latest_expected = [
            "codex: version=8.8.8 | npm | npm install -g @probe/codex@latest | update available: 9.9.9",
            "grok: version=9.9.9 | homebrew | brew upgrade grok | up to date (9.9.9)",
        ]
        missing = wait_for_all(latest_expected, args.timeout)
        latest = read_screen()
        (evidence / "doctor-latest.txt").write_text(latest + "\n")
        if missing:
            raise RuntimeError(f"the latest report is missing: {missing}")
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_command("/doctor codex")
        if not wait_for("baton doctor | codex", args.timeout):
            raise RuntimeError("/doctor codex did not open the focused report")
        focused_expected = [
            "version: 8.8.8",
            "install: npm",
            "package: @probe/codex",
            "update: npm install -g @probe/codex@latest",
        ]
        missing = wait_for_all(focused_expected, args.timeout)
        focused = read_screen()
        (evidence / "doctor-codex.txt").write_text(focused + "\n")
        if missing:
            raise RuntimeError(f"the focused report is missing: {missing}")
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_command("/doctor")
        if not wait_for("updates:", args.timeout):
            raise RuntimeError("the full report did not reopen")
        os.write(master, b"u")
        if not wait_for("update a harness", args.timeout):
            raise RuntimeError("u did not open the update picker")
        picker = read_screen()
        (evidence / "doctor-update-picker.txt").write_text(picker + "\n")
        if "npm install -g @probe/codex@latest" not in picker:
            raise RuntimeError("the picker does not name the codex update command")
        os.write(master, b"\x1b[B")
        time.sleep(0.2)
        os.write(master, b"\r")
        if not wait_for("updated codex", args.timeout):
            raise RuntimeError("the codex update did not finish")
        updated_expected = [
            "updated codex",
            "version: 9.9.9",
            "added 1 package",
        ]
        missing = wait_for_all(updated_expected, args.timeout)
        updated = read_screen()
        (evidence / "doctor-codex-updated.txt").write_text(updated + "\n")
        if missing:
            raise RuntimeError(f"the updated report is missing: {missing}")
        if not npm_log.is_file():
            raise RuntimeError("the npm update command never ran")
        npm_argv = npm_log.read_text().strip()
        if "install -g @probe/codex@latest" not in npm_argv:
            raise RuntimeError(f"unexpected npm argv: {npm_argv}")
        os.write(master, b"\x1b")
        time.sleep(0.2)
        type_command("/doctor latest claude")
        if not wait_for("latest: unknown", args.timeout):
            raise RuntimeError("/doctor latest claude did not explain the unknown release")
        latest_focused = read_screen()
        (evidence / "doctor-latest-claude.txt").write_text(latest_focused + "\n")
        if "vendor CLI has no release query" not in latest_focused:
            raise RuntimeError("the claude latest note is missing")
        summary = {
            "binary_sha256": binary_identity(binary),
            "report_ms": report_ms,
            "rows": expected,
            "focused_rows": focused_expected,
            "updated_rows": updated_expected,
            "npm_argv": npm_argv,
            "screens": [
                "doctor-report.txt",
                "doctor-codex.txt",
                "doctor-update-picker.txt",
                "doctor-codex-updated.txt",
            ],
        }
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "doctor-probe-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
