#!/usr/bin/env python3
"""Drive an `@` file mention through a PTY and assert the ranked insertion."""

import argparse
import json
import os
import pty
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from slash_probe import screen_text
from tui_probe import binary_identity, pump, set_size, wait_for

FILES = (
    "src/main.rs",
    "src/parser/mod.rs",
    "README.md",
    "docs/My File.md",
    "My Café Dir/note.md",
)


def prepare() -> tuple[str, str, Path]:
    root = Path(tempfile.mkdtemp(prefix="baton-file-ref-"))
    home = root / "home"
    work = root / "work"
    home.mkdir()
    work.mkdir()
    for relative in FILES:
        path = work / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("# fixture\n")
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=work, check=True)
    subprocess.run(["git", "add", "."], cwd=work, check=True)
    subprocess.run(
        ["git", "-c", "user.email=probe@example.com", "-c", "user.name=probe",
         "commit", "-qm", "init"],
        cwd=work,
        check=True,
    )
    (home / "config.json").write_text(
        '{"defaultModels":{"opencode":"openrouter/moonshotai/kimi-k3"}}\n'
    )
    return str(home), str(work), root


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    home, work, root = prepare()
    outside = root / "outside.txt"
    outside.write_text("# outside fixture\n")
    evidence = Path(args.evidence_dir) / f"file-ref-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    master, slave = pty.openpty()
    set_size(master, args.width, args.height)
    env = dict(os.environ, BATON_HOME=home, TERM="xterm-256color")
    proc = subprocess.Popen(
        [str(binary)], stdin=slave, stdout=slave, stderr=slave,
        cwd=work, env=env, close_fds=True,
    )
    os.close(slave)
    transcript = bytearray()
    missing: list[str] = []
    try:
        if not wait_for(master, "Ask anything", args.timeout, transcript):
            raise RuntimeError("TUI did not show its composer")
        os.write(master, b"explain @src/ma")
        pump(master, 1.6, transcript)
        offered = screen_text(transcript, args.width, args.height)
        (evidence / "mention-list.txt").write_text(offered + "\n")
        for value in ["src/main.rs", "project file", "tab/enter complete"]:
            if value not in offered:
                missing.append(f"mention list: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        inserted = screen_text(transcript, args.width, args.height)
        (evidence / "mention-inserted.txt").write_text(inserted + "\n")
        if "explain @src/main.rs" not in inserted:
            missing.append("mention insertion keeps the prompt and replaces the token")
        if "@src/ma " in inserted:
            missing.append("mention insertion left the partial token behind")

        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("explain @src/main.rs ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@src")
        pump(master, 1.4, transcript)
        directories = screen_text(transcript, args.width, args.height)
        (evidence / "directory-mentions.txt").write_text(directories + "\n")
        for value in ["src/", "project directory"]:
            if value not in directories:
                missing.append(f"directory mentions: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        directory_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "directory-inserted.txt").write_text(directory_inserted + "\n")
        if "@src/" not in directory_inserted:
            missing.append("directory insertion adds the trailing slash")
        os.write(master, b"ma")
        pump(master, 1.2, transcript)
        narrowed = screen_text(transcript, args.width, args.height)
        (evidence / "directory-narrowed.txt").write_text(narrowed + "\n")
        if "src/main.rs" not in narrowed:
            missing.append("typing after a directory narrows inside it")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        narrowed_inserted = screen_text(transcript, args.width, args.height)
        if "@src/main.rs " not in narrowed_inserted:
            missing.append("the narrowed file completes after a directory mention")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@src/main.rs ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"mail a@b")
        pump(master, 0.8, transcript)
        address = screen_text(transcript, args.width, args.height)
        (evidence / "address-no-mention.txt").write_text(address + "\n")
        if "project file" in address:
            missing.append("an email address opened the mention picker")
        if "loading project files" in address:
            missing.append("an email address started an index load")
        for _ in range(len("mail a@b")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"use @openrouter")
        pump(master, 1.0, transcript)
        model_first_word = screen_text(transcript, args.width, args.height)
        (evidence / "model-first-word.txt").write_text(model_first_word + "\n")
        for value in [
            "model:opencode/openrouter/moonshotai/kimi-k3",
            "opencode model",
        ]:
            if value not in model_first_word:
                missing.append(f"model mention before a space: {value}")
        os.write(master, b" ")
        pump(master, 0.8, transcript)
        model_after_space = screen_text(transcript, args.width, args.height)
        (evidence / "model-after-space.txt").write_text(model_after_space + "\n")
        if "model:opencode/openrouter/moonshotai/kimi-k3" not in model_after_space:
            missing.append("a space closed the active model mention picker")
        os.write(master, b"kimi")
        pump(master, 1.0, transcript)
        model_mentions = screen_text(transcript, args.width, args.height)
        (evidence / "model-mentions.txt").write_text(model_mentions + "\n")
        for value in [
            "model:opencode/openrouter/moonshotai/kimi-k3",
            "opencode model",
        ]:
            if value not in model_mentions:
                missing.append(f"model mentions: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        model_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "model-inserted.txt").write_text(model_inserted + "\n")
        if "use model:opencode/openrouter/moonshotai/kimi-k3 " not in model_inserted:
            missing.append("model mention did not insert its bare reference")
        if "@openrouter kimi" in model_inserted:
            missing.append("model mention insertion left the @ query behind")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("use model:opencode/openrouter/moonshotai/kimi-k3 ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"meet @ 5pm")
        pump(master, 0.8, transcript)
        prose_space = screen_text(transcript, args.width, args.height)
        (evidence / "space-after-at.txt").write_text(prose_space + "\n")
        if "opencode model" in prose_space or "project file" in prose_space:
            missing.append("a space after @ opened the mention picker")
        for _ in range(len("meet @ 5pm")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@My File")
        pump(master, 1.0, transcript)
        spaced_file = screen_text(transcript, args.width, args.height)
        (evidence / "spaced-file-mentions.txt").write_text(spaced_file + "\n")
        for value in ["docs/My File.md", "project file"]:
            if value not in spaced_file:
                missing.append(f"spaced file mention: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        spaced_file_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "spaced-file-inserted.txt").write_text(spaced_file_inserted + "\n")
        if "@docs/My File.md " not in spaced_file_inserted:
            missing.append("spaced file mention insertion failed")
        if "\u2191\u2193 select" in spaced_file_inserted:
            missing.append("the picker reopened on the accepted spaced file mention")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@docs/My File.md ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@./My File")
        pump(master, 1.0, transcript)
        prefixed_spaced_file = screen_text(transcript, args.width, args.height)
        (evidence / "prefixed-spaced-file-mentions.txt").write_text(prefixed_spaced_file + "\n")
        for value in ["docs/My File.md", "project file"]:
            if value not in prefixed_spaced_file:
                missing.append(f"prefixed spaced file mention: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        prefixed_spaced_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "prefixed-spaced-file-inserted.txt").write_text(
            prefixed_spaced_inserted + "\n"
        )
        if "@docs/My File.md " not in prefixed_spaced_inserted:
            missing.append("prefixed spaced file mention insertion failed")
        if "\u2191\u2193 select" in prefixed_spaced_inserted:
            missing.append("the picker reopened on the accepted prefixed file mention")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@docs/My File.md ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@./src/ma")
        pump(master, 1.0, transcript)
        prefixed_file = screen_text(transcript, args.width, args.height)
        (evidence / "prefixed-file-mentions.txt").write_text(prefixed_file + "\n")
        for value in ["src/main.rs", "project file"]:
            if value not in prefixed_file:
                missing.append(f"prefixed file mention: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        prefixed_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "prefixed-file-inserted.txt").write_text(prefixed_inserted + "\n")
        if "@src/main.rs " not in prefixed_inserted:
            missing.append("prefixed file mention insertion failed")
        if "\u2191\u2193 select" in prefixed_inserted:
            missing.append("the picker reopened on the accepted prefixed file")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@src/main.rs ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@./ My File")
        pump(master, 0.8, transcript)
        prefixed_prose = screen_text(transcript, args.width, args.height)
        (evidence / "prefixed-space-prose.txt").write_text(prefixed_prose + "\n")
        if "project file" in prefixed_prose or "project directory" in prefixed_prose:
            missing.append("a space after a stripped path prefix opened the file picker")
        for _ in range(len("@./ My File")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@@ My File")
        pump(master, 0.8, transcript)
        repeated_prose = screen_text(transcript, args.width, args.height)
        (evidence / "repeated-at-space-prose.txt").write_text(repeated_prose + "\n")
        if "project file" in repeated_prose or "project directory" in repeated_prose:
            missing.append("a space after a repeated @ prefix opened the file picker")
        for _ in range(len("@@ My File")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, "@My Café".encode())
        pump(master, 1.0, transcript)
        accented_directory = screen_text(transcript, args.width, args.height)
        (evidence / "accented-directory-mentions.txt").write_text(accented_directory + "\n")
        for value in ["My Café Dir/", "project directory"]:
            if value not in accented_directory:
                missing.append(f"accented directory mention: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        accented_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "accented-directory-inserted.txt").write_text(accented_inserted + "\n")
        if "@My Café Dir/" not in accented_inserted:
            missing.append("accented directory insertion adds the trailing slash")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@My Café Dir/")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, b"@@src")
        pump(master, 1.0, transcript)
        repeated_prefix = screen_text(transcript, args.width, args.height)
        (evidence / "repeated-at-mentions.txt").write_text(repeated_prefix + "\n")
        for value in ["src/", "project directory", "src/main.rs", "project file"]:
            if value not in repeated_prefix:
                missing.append(f"repeated @ mention: {value}")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        repeated_directory = screen_text(transcript, args.width, args.height)
        (evidence / "repeated-at-directory-inserted.txt").write_text(repeated_directory + "\n")
        if "@src/" not in repeated_directory:
            missing.append("repeated @ mention insertion replaces both @ signs")
        if "@@src" in repeated_directory:
            missing.append("repeated @ mention insertion left the second @ behind")
        os.write(master, b"ma")
        pump(master, 1.2, transcript)
        repeated_narrowed = screen_text(transcript, args.width, args.height)
        (evidence / "repeated-at-narrowed.txt").write_text(repeated_narrowed + "\n")
        if "src/main.rs" not in repeated_narrowed:
            missing.append("repeated @ mention directory narrows to the file")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        repeated_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "repeated-at-inserted.txt").write_text(repeated_inserted + "\n")
        if "@src/main.rs " not in repeated_inserted:
            missing.append("narrowed repeated @ mention completes the file")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        for _ in range(len("@src/main.rs ")):
            os.write(master, b"\x7f")
        pump(master, 0.4, transcript)

        os.write(master, f"@{outside}".encode())
        pump(master, 0.8, transcript)
        absolute = screen_text(transcript, args.width, args.height)
        (evidence / "absolute-mention.txt").write_text(absolute + "\n")
        if "absolute file" not in absolute:
            missing.append("an absolute path did not offer an absolute file")
        os.write(master, b"\t")
        pump(master, 0.6, transcript)
        absolute_inserted = screen_text(transcript, args.width, args.height)
        (evidence / "absolute-inserted.txt").write_text(absolute_inserted + "\n")
        if f"@{outside} " not in absolute_inserted:
            missing.append("the absolute path was not inserted as a mention")

        os.write(master, b"\x03")
        pump(master, 0.2, transcript)
        os.write(master, b"\x03")
        pump(master, 0.6, transcript)
    finally:
        try:
            os.close(master)
        except OSError:
            pass
        proc.kill()
        proc.wait(timeout=5)

    summary = {
        "passed": not missing,
        "binary": binary_identity(binary),
        "missing": missing,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
