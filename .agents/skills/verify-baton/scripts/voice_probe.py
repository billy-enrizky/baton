#!/usr/bin/env python3
"""Prove `/voice` dictation end to end in the real TUI.

A fake recorder stands in for the microphone and a fake whisper binary stands
in for the local transcription backend, so the probe proves the command, the
recorder child, the auto-stop timer, the transcription phase, the composer
insertion, cancel, and the audit row without a network or a real microphone.

Checks:
- `/voice` starts the recorder and the composer hint says how to stop it.
- Enter stops the recorder, transcribes, and inserts the transcript.
- `/voice <path>` transcribes an existing clip without a recorder.
- `/voice 1` stops on its own timer and inserts the transcript.
- Esc cancels a live recording without transcribing, and the recorder stops.
- `/voice 0` and a missing file report their reasons instead of recording.
- The audit row records `speech.transcribe` with the backend and byte count,
  never the transcript text.
"""

from __future__ import annotations

import argparse
import base64
import importlib.util
import json
import os
import pty
import signal
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

TRANSCRIPT = "hello from voice"
WHISPER_TEXT = TRANSCRIPT + "\n"

RECORDER = """#!/bin/sh
out="$1"
log="$(dirname "$0")/recorder.log"
printf 'leader=%s\\n' "$$" >> "$log"
printf 'RIFFfake-voice-audio' > "$out"
printf 'start\\n' >> "$log"
(
  trap 'printf "descendant-stopped\\n" >> "$log"; exit 0' TERM
  while :; do sleep 1; done
) </dev/null >/dev/null 2>&1 &
while IFS= read -r line; do
  if [ "$line" = "q" ]; then
    printf 'stop-q\\n' >> "$log"
    exit 0
  fi
done
printf 'stop-eof\\n' >> "$log"
exit 0
"""

WHISPER = """#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    -f) input="$2"; shift 2 ;;
    *) shift ;;
  esac
done
printf '%s' "$BATON_VOICE_PROBE_TEXT" > "$input.txt"
"""


def launch(
    binary: Path, home: Path, cwd: Path, extra: dict[str, str], width: int, height: int
):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)
    env.update(extra)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(cwd)
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, width, height)
    return pid, master


def screen_lines(transcript: bytearray, width: int, height: int) -> list[str]:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return screen.lines()


def write_executable(path: Path, body: str) -> None:
    path.write_text(body)
    path.chmod(0o755)


def recorder_stops(log: Path) -> int:
    if not log.is_file():
        return 0
    return sum(
        1 for line in log.read_text().splitlines() if line.startswith("stop-")
    )


def recorder_starts(log: Path) -> int:
    if not log.is_file():
        return 0
    return sum(1 for line in log.read_text().splitlines() if line == "start")


def recorder_descendants_stopped(log: Path) -> int:
    if not log.is_file():
        return 0
    return sum(
        1 for line in log.read_text().splitlines() if line == "descendant-stopped"
    )


def recorder_groups(log: Path) -> list[int]:
    if not log.is_file():
        return []
    groups: set[int] = set()
    for line in log.read_text().splitlines():
        if not line.startswith("leader="):
            continue
        text = line.split("=", 1)[1].strip()
        if text.isdigit() and int(text) > 0:
            groups.add(int(text))
    return sorted(groups)


def reap_recorder_groups(groups: list[int]) -> None:
    for group in groups:
        try:
            os.killpg(group, signal.SIGTERM)
        except (ProcessLookupError, PermissionError):
            pass
    if groups:
        time.sleep(0.2)
    for group in groups:
        try:
            os.killpg(group, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass


def speech_audit_rows(home: Path) -> list[tuple[str, str, str]]:
    import sqlite3

    database = home / "baton.sqlite"
    if not database.is_file():
        return []
    connection = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    try:
        rows = connection.execute(
            "SELECT payload_digest, result, metadata FROM audit_events WHERE action = ? ORDER BY id",
            ("speech.transcribe",),
        ).fetchall()
        return [(row[0], row[1], row[2] or "") for row in rows]
    finally:
        connection.close()


def metadata_names_counts(metadata: str) -> bool:
    try:
        data = json.loads(metadata)
    except ValueError:
        return False
    if not isinstance(data, dict) or set(data) != {"backend", "bytes", "duration_ms"}:
        return False
    return (
        isinstance(data.get("backend"), str)
        and isinstance(data.get("bytes"), int)
        and not isinstance(data.get("bytes"), bool)
        and isinstance(data.get("duration_ms"), int)
        and not isinstance(data.get("duration_ms"), bool)
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=100)
    parser.add_argument("--height", type=int, default=30)
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    home = Path(tempfile.mkdtemp(prefix="baton-voice-home-"))
    cwd = Path(tempfile.mkdtemp(prefix="baton-voice-cwd-"))
    recorder = home / "fake-recorder"
    whisper = home / "fake-whisper"
    model = home / "ggml-voice-probe.bin"
    write_executable(recorder, RECORDER)
    write_executable(whisper, WHISPER)
    model.write_bytes(b"model")
    clip = cwd / "clip.wav"
    clip.write_bytes(b"RIFF-probe-audio")
    recorder_log = home / "recorder.log"

    evidence = Path(args.evidence_dir) / f"voice-{probe.unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    identity = probe.binary_identity(binary)
    extra = {
        "BATON_VOICE_RECORDER": str(recorder),
        "BATON_WHISPER_BIN": str(whisper),
        "BATON_WHISPER_MODEL": str(model),
        "BATON_VOICE_PROBE_TEXT": WHISPER_TEXT,
    }
    pid, master = launch(binary, home, cwd, extra, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []

    def clear_composer() -> None:
        os.write(master, b"\x15")
        probe.pump(master, 0.3, transcript)

    def screen() -> list[str]:
        return screen_lines(transcript, args.width, args.height)

    def wait_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            probe.pump(master, 0.15, transcript)
            if needle in " ".join(screen()):
                return True
        return False

    try:
        checks.append(
            ("composer ready", probe.wait_for(master, "Ask anything", 12.0, transcript))
        )
        probe.pump(master, 0.4, transcript)

        # 1. `/voice` starts the recorder and names how to stop it.
        os.write(master, b"/voice\r")
        checks.append(
            (
                "recording hint appears",
                probe.wait_for(master, "recording voice input", 6.0, transcript),
            )
        )
        probe.pump(master, 0.4, transcript)
        lines = screen()
        checks.append(
            (
                "recording hint names enter and esc",
                any("recording voice input | enter stops, esc cancels" in line for line in lines),
            )
        )

        # 2. Plain Enter stops the recorder, transcribes, and inserts.
        os.write(master, b"\r")
        checks.append(
            (
                "enter transcribes into the composer",
                probe.wait_for(master, TRANSCRIPT, 15.0, transcript),
            )
        )
        probe.pump(master, 0.5, transcript)
        lines = screen()
        checks.append(
            ("transcript sits in the composer", any(TRANSCRIPT in line for line in lines))
        )
        checks.append(
            (
                "insertion notice names the backend",
                any("voice input added" in line and "whisper" in line for line in lines),
            )
        )
        checks.append(
            ("enter stopped the recorder child", recorder_stops(recorder_log) >= 1)
        )
        checks.append(
            (
                "enter stopped the descendant left in the recorder group",
                recorder_descendants_stopped(recorder_log) >= 1,
            )
        )
        clear_composer()

        # 3. `/voice <path>` transcribes an existing clip without a recorder.
        before_path = len(transcript)
        starts_before_path = recorder_starts(recorder_log)
        os.write(master, b"/voice clip.wav\r")
        checks.append(
            (
                "audio path transcribes into the composer",
                probe.wait_for(master, TRANSCRIPT, 15.0, transcript),
            )
        )
        probe.pump(master, 0.5, transcript)
        lines = screen()
        checks.append(
            (
                "audio path transcript sits in the composer",
                any(TRANSCRIPT in line for line in lines),
            )
        )
        checks.append(
            (
                "audio path starts no recorder",
                recorder_stops(recorder_log) == 1
                and recorder_starts(recorder_log) == starts_before_path
                and len(transcript) > before_path,
            )
        )
        clear_composer()

        # 4. `/voice 1` stops on its own timer.
        os.write(master, b"/voice 1\r")
        checks.append(
            (
                "auto-stop hint names the seconds",
                wait_screen("recording voice input for 1s", 6.0),
            )
        )
        checks.append(
            (
                "auto-stop transcribes without enter",
                probe.wait_for(master, TRANSCRIPT, 15.0, transcript),
            )
        )
        probe.pump(master, 0.5, transcript)
        checks.append(
            ("auto-stop recorder stopped", recorder_stops(recorder_log) >= 2)
        )
        clear_composer()

        # 5. Esc cancels a live recording without transcribing.
        os.write(master, b"/voice\r")
        checks.append(
            (
                "second recording starts",
                probe.wait_for(master, "recording voice input", 6.0, transcript),
            )
        )
        probe.pump(master, 0.4, transcript)
        escape_offset = len(transcript)
        os.write(master, b"\x1b")
        checks.append(
            (
                "escape cancels the recording",
                probe.wait_for(master, "voice recording cancelled", 6.0, transcript),
            )
        )
        probe.pump(master, 0.8, transcript)
        escape_suffix = bytes(transcript[escape_offset:]).decode("utf-8", "replace")
        checks.append(
            ("escape inserts no transcript", "voice input added" not in escape_suffix)
        )
        checks.append(
            (
                "escape leaves the composer empty",
                not any(TRANSCRIPT in line for line in screen()),
            )
        )
        checks.append(
            ("escape stops the recorder child", recorder_stops(recorder_log) >= 3)
        )

        # 6. Bad arguments report their reasons.
        os.write(master, b"/voice 0\r")
        checks.append(
            (
                "zero seconds is refused",
                wait_screen("voice records for 1 to 240 seconds", 6.0),
            )
        )
        probe.pump(master, 0.3, transcript)
        clear_composer()
        os.write(master, b"/voice missing-clip.wav\r")
        checks.append(
            (
                "missing audio reports the read error",
                probe.wait_for(master, "cannot read", 6.0, transcript),
            )
        )
        probe.pump(master, 0.3, transcript)
        lines = screen()
        checks.append(
            (
                "missing audio names the file",
                any("missing-clip.wav" in line for line in lines),
            )
        )
        clear_composer()
        (evidence / "screen.txt").write_text("\n".join(screen()) + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
    finally:
        try:
            os.write(master, b"\x15")
            probe.pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
        except OSError:
            pass
        probe.pump(master, 0.4, transcript)
        try:
            os.close(master)
        except OSError:
            pass
        exit_code = probe.reap(pid, 5)
        reap_recorder_groups(recorder_groups(recorder_log))
        rows = speech_audit_rows(home)
        # Three transcriptions completed (the plain /voice, the audio path, and
        # the timed /voice 1); the cancelled recording, the refused `/voice 0`,
        # and the missing file return before any backend call, so they write no
        # row.
        checks.append(("speech.transcribe rows were audited", len(rows) == 3))
        checks.append(
            (
                "audit row stores a digest, not the transcript",
                all(len(digest) == 64 for digest, _, _ in rows),
            )
        )
        checks.append(
            (
                "audit rows record the real result",
                [result for _, result, _ in rows] == ["ok", "ok", "ok"],
            )
        )
        checks.append(
            (
                "audit metadata names backend, bytes, and duration",
                len(rows) == 3 and all(metadata_names_counts(metadata) for _, _, metadata in rows),
            )
        )
        encoded_audio = [
            base64.b64encode(value).decode("ascii")
            for value in (b"RIFFfake-voice-audio", b"RIFF-probe-audio")
        ]
        checks.append(
            (
                "audit rows never store the transcript or the audio",
                all(
                    TRANSCRIPT not in metadata
                    and "RIFFfake" not in metadata
                    and "RIFF-probe" not in metadata
                    and not any(encoded in metadata for encoded in encoded_audio)
                    for _, _, metadata in rows
                ),
            )
        )
        for path in (home, cwd):
            for child in sorted(path.rglob("*"), reverse=True):
                if child.is_file() or child.is_symlink():
                    child.unlink()
                elif child.is_dir():
                    child.rmdir()
            path.rmdir()

    passed = all(ok for _, ok in checks) and exit_code == 0
    summary = {
        "passed": passed,
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "exit_code": exit_code,
        "binary": identity,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
