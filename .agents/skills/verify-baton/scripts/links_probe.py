#!/usr/bin/env python3
"""Prove the transcript file-link parser through the real TUI `/links` picker.

A fake Codex prints the Orca file-link shapes a tool would print: an unquoted
spaced first folder, a GNU ls shell-escaped name, a quoted git binary line, a
remote scp target that must not link, an email sentence beside a local path,
curly-quoted paths (also inside curly prose), a route-folder path with a
parenthesized or colon line, an R traceback `path.R#line` reference, Erlang
stack-trace frames, Git stat/numstat/mode/brace-rename lines, Markdown
destinations, line-prefix diagnostics, a Node stack frame with punctuation in
the folder, a timestamp filename, spaced filenames with ASCII and en dash line
ranges, Markdown and colon en dash ranges, bare extensionless filenames and
path locations, and a cksum decoy. The probe opens `/links`, scrolls past the
first window, filters it, scrolls the filtered rows, opens one link in a stub
editor, and asserts the picker rows and the editor argument.

No model tokens are spent and the real store is never touched.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

TRANSCRIPT = "\n".join(
    [
        "My Docs/a.txt:1:hello",
        "modified:   My Docs/a.txt:2",
        "-rw-rw-r-- 1 user group 0 Dec 25 13:01 'it'\\''s & co.md'",
        "scp deploy@host:docs/readme.md:12 .",
        "Binary files a/assets/logo.png and b/assets/logo.png differ",
        '"bob@x.com: see src/a.rs:4"',
        "open \u201Csrc/my dir/a.txt\u201D now",
        "open \u2018src/my dir/b.txt\u2019 now",
        "open \u201CCan't open 'src/my dir/c.txt'\u201D now",
        "open \u201CCan\u2019t open \u2018src/my dir/d.txt\u2019\u201D now",
        "[tsl] ERROR in app/(shop)/[id]/page.tsx(10,5)",
        "check app/(shop)/[id]/page.tsx:12",
        "see sales.R#4\u00e9",
        "see R/sales.R#4\u00e9 and R/sales.R#4abc",
        "2: check_rows(kept) at sales.R#72",
        "Error in f() (from R/sales.R#72) : boom",
        "in function a:foo/1 (src/a.erl, line 12)",
        '{a,foo,1,[{file,"src/a.hrl"},{line,9}]}',
        "(notes.txt, line 3) in prose",
        " package.json               | 3 ++-",
        "12      3       packages/web/app.ts",
        " create mode 100644 packages/web/cart.ts",
        "0       0       src/{a => b}/app.ts",
        " rename docs/notes.md => guide book.md (100%)",
        "3915528286 1234 checksums.txt",
        "[notes](docs/notes.md:7)",
        "[spaced](<Space Dir/notes.md:4>)",
        "[page](app/(shop)/[id]/page.tsx:14)",
        "src/my file.ts:12-20",
        "src/my file.ts:12:5-18:10",
        "[http](src/http.ts#L42\u2013L64)",
        "[routes](src/routes.ts:12\u201320)",
        "    ^ (from line 3 of requirements.txt)",
        "fatal: bad config line 4 in file .git/config",
        "    at run (__REPO__/R&D/start.cjs:2:9)",
        "logs/2026-12-28T10:30:00.123-05:00",
        "open Podfile:12 and Podfile, Brewfile, Vagrantfile, Dangerfile, CODEOWNERS, ios/Podfile",
        "prose notPodfile Customfile Fastfile",
        'File "Gemfile", line 3',
        "fatal: bad config line 4 in file Rakefile",
        "(from line 3 of Justfile)",
        'quoted fragment "My Dir/Podfile"',
        "url paren https://example.com/(Procfile)",
    ]
)

EXPECTED_LINKS = 42
EXPECTED_SRC_MATCHES = 12

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

TEXT = __TEXT__


def send(value):
    print(json.dumps(value), flush=True)


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "links-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-1", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "links-t1", "turnId": "turn-1", "itemId": "m", "delta": TEXT}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "links-t1", "turn": {"id": "turn-1", "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": TEXT}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def picker_text(screen: str) -> str:
    lines = screen.splitlines()
    start = next((i for i, line in enumerate(lines) if "links | enter open" in line), None)
    if start is None:
        return ""
    box = [lines[start]]
    for line in lines[start + 1 :]:
        if not line.startswith("│"):
            break
        box.append(line)
    return "\n".join(box)


def picker_labels(picker: str) -> set[str]:
    labels = set()
    for line in picker.splitlines():
        if not line.startswith("│"):
            continue
        body = line.strip("│").strip()
        if not body or body.startswith("links |"):
            continue
        body = body.removeprefix("❯ ").strip()
        labels.add(body.split("  ", 1)[0])
    return labels


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.03)
    return False


def prepare() -> tuple[str, str, str, Path]:
    root = Path(tempfile.mkdtemp(prefix="baton-links-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (repo / ".git").mkdir()
    (repo / "My Docs").mkdir()
    (repo / "My Docs/a.txt").write_text("".join(f"line {n}\n" for n in range(1, 20)))
    (repo / "src").mkdir()
    (repo / "src/a.rs").write_text("fn main() {}\n")
    (repo / "src/a.erl").write_text("-module(a).\n")
    (repo / "src/a.hrl").write_text("-record(a, {}).\n")
    (repo / "sales.R").write_text("# sales\n")
    (repo / "R").mkdir()
    (repo / "R/sales.R").write_text("# sales\n")
    (repo / "notes.txt").write_text("notes\n")
    (repo / "docs").mkdir()
    (repo / "docs/readme.md").write_text("# readme\n")
    (repo / "docs/notes.md").write_text("# notes\n")
    (repo / "Space Dir").mkdir()
    (repo / "Space Dir/notes.md").write_text("# spaced\n")
    (repo / "package.json").write_text("{}\n")
    (repo / "packages/web").mkdir(parents=True)
    (repo / "packages/web/app.ts").write_text("x\n")
    (repo / "packages/web/cart.ts").write_text("x\n")
    (repo / "src/b").mkdir(parents=True)
    (repo / "src/b/app.ts").write_text("x\n")
    (repo / "guide book.md").write_text("# guide\n")
    (repo / "checksums.txt").write_text("decoy\n")
    (repo / "assets").mkdir()
    (repo / "assets/logo.png").write_bytes(b"\x89PNG\r\n")
    (repo / "it's & co.md").write_text("# co\n")
    (repo / "a & b.md'").write_text("# trailing apostrophe\n")
    (repo / ".git/config").write_text("[core]\n")
    (repo / "requirements.txt").write_text("demo==1\n")
    (repo / "src/my file.ts").write_text("x\n")
    (repo / "src/http.ts").write_text(
        "".join(f"line {n}\n" for n in range(1, 80))
    )
    (repo / "src/routes.ts").write_text(
        "".join(f"line {n}\n" for n in range(1, 80))
    )
    (repo / "R&D").mkdir()
    (repo / "R&D/start.cjs").write_text("x\n")
    (repo / "logs").mkdir()
    (repo / "logs/2026-12-28T10:30:00.123-05:00").write_text("x\n")
    (repo / "Podfile").write_text("".join(f"line {n}\n" for n in range(1, 20)))
    (repo / "Brewfile").write_text("brew 'jq'\n")
    (repo / "Vagrantfile").write_text("# vagrant\n")
    (repo / "Dangerfile").write_text("# danger\n")
    (repo / "CODEOWNERS").write_text("* @team\n")
    (repo / "Customfile").write_text("not a known extensionless name\n")
    (repo / "ios").mkdir()
    (repo / "ios/Podfile").write_text("platform :ios\n")
    (repo / "Gemfile").write_text("source 'https://rubygems.org'\n")
    (repo / "Rakefile").write_text("task :default\n")
    (repo / "Justfile").write_text("default:\n")
    (repo / "Procfile").write_text("web: bin/run\n")
    (repo / "My Dir").mkdir()
    (repo / "My Dir/Podfile").write_text("platform :ios\n")
    (repo / "Dir").mkdir()
    (repo / "Dir/Podfile").write_text("platform :ios\n")
    (repo / "src/my dir").mkdir()
    for name in ("a.txt", "b.txt", "c.txt", "d.txt"):
        (repo / "src/my dir" / name).write_text("# curly\n")
    (repo / "app/(shop)/[id]").mkdir(parents=True)
    (repo / "app/(shop)/[id]/page.tsx").write_text(
        "".join(f"line {n}\n" for n in range(1, 20))
    )

    editor_log = root / "editor.log"
    vim = bin_dir / "vim"
    vim.write_text(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$BATON_LINKS_EDITOR_LOG\"\n"
    )
    vim.chmod(0o755)

    agent = bin_dir / "fake_codex.py"
    transcript = TRANSCRIPT.replace("__REPO__", str(repo))
    agent.write_text(FAKE_CODEX.replace("__TEXT__", json.dumps(transcript)))
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text("#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n')
    codex.chmod(0o755)

    (home / "config.json").write_text(json.dumps({"defaultProvider": "codex"}) + "\n")
    return str(home), str(repo), str(bin_dir), editor_log


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    home, repo, bin_dir, editor_log = prepare()
    evidence = Path(args.evidence_dir) / f"links-probe-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = home
        env["BATON_LINKS_EDITOR_LOG"] = str(editor_log)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["EDITOR"] = "vim"
        env.pop("VISUAL", None)
        env.pop("BATON_HEADFUL", None)
        os.execvpe(str(binary), [str(binary), "--mode", "single"], env)

    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    screens: dict[str, str] = {}
    editor_args: list[str] = []
    try:
        checks["composer"] = wait_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"hello\r")
        checks["turn shown"] = wait_screen(
            master, "src/a.rs:4", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/links\r")
        checks["picker open"] = wait_screen(
            master, "links | enter open", args.timeout, transcript, args.width, args.height
        )
        probe.pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        picker = picker_text(screen)
        screens["all"] = screen
        checks["forty-two links"] = f"1/{EXPECTED_LINKS}" in picker
        checks["spaced folder line 1 hidden"] = "My Docs/a.txt:1" not in picker

        views = [picker]
        for _ in range(8):
            os.write(master, b"j" * 5)
            probe.pump(master, 0.4, transcript)
            views.append(picker_text(screen_text(transcript, args.width, args.height)))
        os.write(master, b"j" * 10)
        probe.pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        scrolled = picker_text(screen)
        views.append(scrolled)
        combined = "\n".join(views)
        labels = picker_labels(combined)
        screens["scrolled"] = screen
        checks["erlang stack frame line"] = "src/a.erl:12" in combined
        checks["erlang tuple line"] = "src/a.hrl:9" in combined
        checks["git stat line"] = "package.json" in combined
        checks["git numstat line"] = "packages/web/app.ts" in combined
        checks["git mode line"] = "packages/web/cart.ts" in combined
        checks["git brace rename"] = "src/b/app.ts" in combined
        checks["git rename summary"] = "guide book.md" in combined
        checks["markdown destination"] = "docs/notes.md:7" in combined
        checks["markdown angle destination"] = "Space Dir/notes.md:4" in combined
        checks["markdown route destination"] = "app/(shop)/[id]/page.tsx:14" in combined
        checks["line-prefix diagnostics"] = {
            ".git/config:4",
            "requirements.txt:3",
        } <= labels
        checks["node stack punctuation"] = f"{repo}/R&D/start.cjs:2:9" in labels
        checks["timestamp filename"] = (
            "logs/2026-12-28T10:30:00.123-05:00" in labels
        )
        checks["spaced filename range"] = {
            "src/my file.ts:12",
            "src/my file.ts:12:5",
        } <= labels
        checks["en dash markdown hash range"] = "src/http.ts:42" in labels
        checks["en dash colon range"] = "src/routes.ts:12" in labels
        checks["curly double quoted path"] = "src/my dir/a.txt" in combined
        checks["curly single quoted path"] = "src/my dir/b.txt" in combined
        checks["straight quote inside curly prose"] = "src/my dir/c.txt" in combined
        checks["curly path inside curly prose"] = "src/my dir/d.txt" in combined
        checks["route folder parenthesized line"] = (
            "app/(shop)/[id]/page.tsx:10:5" in combined
        )
        checks["route folder colon line"] = "app/(shop)/[id]/page.tsx:12" in combined
        checks["r traceback line"] = (
            "R/sales.R:72" in combined and "sales.R:72" in combined
        )
        checks["r glued letter ignored"] = "sales.R#4" not in combined
        checks["erlang prose line ignored"] = "notes.txt" not in combined
        checks["bare extensionless filenames"] = {
            "Podfile",
            "Podfile:12",
            "Brewfile",
            "Vagrantfile",
            "Dangerfile",
            "CODEOWNERS",
            "ios/Podfile",
        } <= labels
        checks["unknown or missing bare names ignored"] = not (
            {"Customfile", "Fastfile", "notPodfile"} & labels
        )
        checks["bare extensionless diagnostics keep one link"] = {
            "Gemfile:3",
            "Rakefile:4",
            "Justfile:3",
        } <= labels and not ({"Gemfile", "Rakefile", "Justfile"} & labels)
        checks["bare extensionless quoted fragment single link"] = (
            "My Dir/Podfile" in labels and "Dir/Podfile" not in labels
        )
        checks["bare extensionless url parentheses ignored"] = (
            "Procfile" not in labels
        )
        checks["cksum decoy ignored"] = "checksums.txt" not in combined
        checks["remote target filtered"] = "docs/readme.md" not in combined
        checks["picker scrolls to the last link"] = f"{EXPECTED_LINKS}/{EXPECTED_LINKS}" in scrolled
        checks["spaced folder line 1"] = "My Docs/a.txt:1" in scrolled
        checks["spaced folder after label"] = "My Docs/a.txt:2" in scrolled
        checks["gnu ls escaped name"] = "it's & co.md" in scrolled
        checks["git binary path"] = "assets/logo.png" in scrolled
        checks["email sentence local path"] = "src/a.rs:4" in scrolled
        checks["remote target stays hidden"] = "docs/readme.md" not in scrolled

        os.write(master, b"\x1b")
        probe.pump(master, 0.3, transcript)
        os.write(master, b"/links src \r")
        checks["filtered picker"] = wait_screen(
            master, "links | enter open", args.timeout, transcript, args.width, args.height
        )
        probe.pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        filtered_top = picker_text(screen)
        checks["query count"] = f"1/{EXPECTED_SRC_MATCHES}" in filtered_top
        checks["query ignores cksum decoy"] = "checksums.txt" not in filtered_top
        checks["query drops others"] = "My Docs/a.txt" not in filtered_top
        os.write(master, b"j" * EXPECTED_SRC_MATCHES)
        probe.pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        filtered = picker_text(screen)
        screens["filtered"] = screen
        checks["query keeps match"] = f"{EXPECTED_SRC_MATCHES}/{EXPECTED_SRC_MATCHES}" in filtered and "src/a.rs:4" in filtered

        os.write(master, b"\x1b")
        probe.pump(master, 0.3, transcript)
        os.write(master, b"/links my docs\r")
        checks["spaced query picker"] = wait_screen(
            master, "links | enter open", args.timeout, transcript, args.width, args.height
        )
        # The view-transition guard blocks the same key for a second after the
        # picker opens, so a held Enter cannot confirm a row the user did not aim at.
        probe.pump(master, 1.3, transcript)
        os.write(master, b"\r")
        checks["open notice"] = wait_screen(
            master, "opened My Docs/a.txt:2", args.timeout, transcript, args.width, args.height
        )
        if editor_log.exists():
            editor_args = editor_log.read_text().splitlines()
        checks["editor got the line"] = "+2" in editor_args
        checks["editor got the spaced path"] = any(
            arg.endswith("My Docs/a.txt") for arg in editor_args
        )
        screens["after open"] = screen_text(transcript, args.width, args.height)

        (evidence / "screen.txt").write_text(screens["all"] + "\n")
        (evidence / "raw.txt").write_text(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "filtered.txt").write_text(screens["filtered"] + "\n")
        (evidence / "scrolled.txt").write_text(screens["scrolled"] + "\n")
        (evidence / "after-open.txt").write_text(screens["after open"] + "\n")
        passed = all(checks.values())
        summary = {
            "checks": checks,
            "passed": passed,
            "editor_args": editor_args,
            "binary": probe.binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if passed else 1
    finally:
        try:
            os.write(master, b"\x1b")
            probe.pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
            probe.pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            probe.reap(pid, 5)
        except Exception:
            pass
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(repo, ignore_errors=True)
        shutil.rmtree(bin_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
