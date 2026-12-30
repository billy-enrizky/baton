#!/usr/bin/env python3
"""Prove a managed policy pointer resolves a signed remote policy end to end.

The probe starts a local HTTP server on 127.0.0.1 that serves a JWT signed by
an Ed25519 key, writes a pointer policy naming the URL and pinned public key,
and drives the real `baton` binary and TUI:

- `baton policy sign` makes the token and refuses a pointer file.
- `baton policy check` resolves the pointer as a draft: it reports the policy
  and writes no saved copy.
- `baton policy show` on the installed pointer downloads, verifies, saves the
  token, and reports the remote policy.
- A wrong key, a wrong audience, a redirect, and a non-200 answer are refused.
- With the URL down, the saved token keeps the policy applied.
- A saved copy signed by another key is ignored: a required pointer refuses to
  start, and `required: false` applies the pointer itself (no restriction).
- The real TUI starts under the downloaded cap and refuses to start when a
  required pointer has no usable copy.
No model turn is spent.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

def generate_key(directory: Path, name: str) -> tuple[Path, str]:
    """A fresh Ed25519 PKCS#8 PEM private key and SPKI PEM public key."""
    private = directory / f"{name}.pem"
    made = subprocess.run(
        ["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(private)],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if made.returncode != 0:
        raise RuntimeError(
            "openssl with Ed25519 support is required "
            f"(genpkey -algorithm ed25519): {made.stderr.strip()}"
        )
    public = subprocess.run(
        ["openssl", "pkey", "-in", str(private), "-pubout"],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if public.returncode != 0:
        raise RuntimeError(f"openssl pkey -pubout failed: {public.stderr.strip()}")
    return private, public.stdout.strip()


class PolicyServer:
    """A local HTTP server whose answer can be swapped per step."""

    def __init__(self, port: int) -> None:
        self.state: dict[str, object] = {"status": 503, "body": b""}
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                status = int(outer.state["status"])
                body = outer.state["body"]
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args: object) -> None:
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def serve(self, body: bytes, status: int = 200) -> None:
        self.state["body"] = body
        self.state["status"] = status

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def screen_text(width: int, height: int, transcript: bytearray) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=45.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-policy-remote-"))
    home = root / "home"
    work = root / "work"
    evidence = Path(args.evidence_dir) / f"policy-remote-{int(time.time())}"
    for path in (home, work, evidence):
        path.mkdir(parents=True, exist_ok=True)

    admin_key, admin_public = generate_key(root, "admin-key")
    next_key, _ = generate_key(root, "next-key")
    policy = root / "policy.json"
    policy.write_text(
        json.dumps(
            {
                "schemaVersion": 1,
                "organization": "Example Corp",
                "supportUrl": "https://it.example.com/baton",
                "limits": {"maxPermissionMode": "default"},
            }
        )
        + "\n"
    )

    base_env = os.environ.copy()
    base_env["TERM"] = "xterm-256color"
    base_env["NO_COLOR"] = "1"
    base_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    base_env["GIT_CONFIG_NOSYSTEM"] = "1"

    def run(
        argv: list[str], *, installed: Path | None = None, timeout: float = 30.0
    ) -> tuple[int, str, str]:
        env = dict(base_env)
        env["BATON_HOME"] = str(home)
        if installed is None:
            env.pop("BATON_POLICY_FILE", None)
        else:
            env["BATON_POLICY_FILE"] = str(installed)
        output = subprocess.run(
            [str(binary), *argv],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return output.returncode, output.stdout, output.stderr

    server = PolicyServer(0)
    port = server.port
    url = f"http://127.0.0.1:{port}/baton.jwt"
    other_url = f"http://127.0.0.1:{port}/other.jwt"
    pointer = root / "pointer.json"
    optional_pointer = root / "optional-pointer.json"

    def write_pointer(path: Path, *, required: bool) -> None:
        remote: dict[str, object] = {
            "url": url,
            "publicKeys": [admin_public, "not a key"],
        }
        if not required:
            remote["required"] = False
        path.write_text(
            json.dumps(
                {
                    "schemaVersion": 1,
                    "organization": "Example Corp",
                    "remote": remote,
                }
            )
            + "\n"
        )

    write_pointer(pointer, required=True)
    write_pointer(optional_pointer, required=False)
    cache = home / "managed-policy.jwt"
    steps: list[str] = []

    def expect(name: str, condition: bool, detail: str) -> None:
        if not condition:
            raise RuntimeError(f"{name}: {detail}")
        steps.append(name)

    try:
        # `baton policy sign` produces a token for the URL, and refuses a pointer.
        code, out, err = run(
            ["policy", "sign", str(policy), "--key", str(admin_key), "--url", url]
        )
        (evidence / "sign.txt").write_text(out + err)
        expect("sign exits 0", code == 0, f"code={code} output={out + err}")
        token = out.strip()
        expect("sign prints a JWT", token.count(".") == 2, token[:80])
        fingerprint = hashlib.sha256(token.encode()).hexdigest()

        code, out, err = run(
            ["policy", "sign", str(pointer), "--key", str(admin_key), "--url", url]
        )
        expect(
            "sign refuses a pointer",
            code != 0 and "points at a remote policy" in out + err,
            f"code={code} output={out + err}",
        )

        # `policy check` resolves the pointer as a draft and writes no cache.
        server.serve(token.encode())
        code, out, err = run(["policy", "check", str(pointer)])
        (evidence / "check-draft.txt").write_text(out + err)
        text = out + err
        expect(
            "draft check reports the remote policy",
            code == 0
            and f"policy ok | {url} | {fingerprint}" in text
            and "organization | Example Corp" in text
            and "max permission mode | default" in text,
            f"code={code} output={text}",
        )
        expect("draft check writes no saved copy", not cache.exists(), str(cache))

        code, out, err = run(["policy", "check", str(pointer), "--json"])
        summary = json.loads(out) if code == 0 else {}
        expect(
            "draft check --json names the remote source",
            code == 0
            and summary.get("source") == url
            and summary.get("fingerprint") == fingerprint
            and summary.get("maxPermissionMode") == "default",
            f"code={code} output={out + err}",
        )

        # A token signed by another pinned key, for another URL, or a redirect is refused.
        code, next_out, _ = run(
            ["policy", "sign", str(policy), "--key", str(next_key), "--url", url]
        )
        expect("sign with the next key exits 0", code == 0, next_out)
        server.serve(next_out.strip().encode())
        code, out, err = run(["policy", "check", str(pointer)])
        expect(
            "wrong key is refused",
            code != 0 and "not signed for this URL by a pinned key" in out + err,
            f"code={code} output={out + err}",
        )

        code, wrong_aud, _ = run(
            ["policy", "sign", str(policy), "--key", str(admin_key), "--url", other_url]
        )
        expect("sign for another URL exits 0", code == 0, wrong_aud)
        server.serve(wrong_aud.strip().encode())
        code, out, err = run(["policy", "check", str(pointer)])
        expect(
            "wrong audience is refused",
            code != 0 and "not signed for this URL by a pinned key" in out + err,
            f"code={code} output={out + err}",
        )

        server.serve(token.encode(), status=302)
        code, out, err = run(["policy", "check", str(pointer)])
        expect(
            "a redirect is refused",
            code != 0 and "HTTP 302" in out + err,
            f"code={code} output={out + err}",
        )

        server.serve(b"<html>Sign in</html>".decode().encode())
        code, out, err = run(["policy", "check", str(pointer)])
        expect(
            "an HTML sign-in page is refused",
            code != 0 and "not a JWT" in out + err,
            f"code={code} output={out + err}",
        )

        # `policy show` on the installed pointer downloads and saves the token.
        server.serve(token.encode())
        code, out, err = run(["policy", "show"], installed=pointer)
        (evidence / "show-installed.txt").write_text(out + err)
        text = out + err
        expect(
            "installed pointer applies the remote policy",
            code == 0
            and f"source | {url}" in text
            and f"fingerprint | {fingerprint}" in text
            and "organization | Example Corp" in text
            and "max permission mode | default" in text,
            f"code={code} output={text}",
        )
        expect(
            "installed pointer saves the verified token",
            cache.is_file() and cache.read_text() == token,
            f"cache={cache.exists()}",
        )

        # The URL goes down: the saved token keeps the policy applied.
        server.stop()
        code, out, err = run(["policy", "show"], installed=pointer)
        (evidence / "show-fallback.txt").write_text(out + err)
        text = out + err
        expect(
            "saved token falls back when the URL is down",
            code == 0
            and f"fingerprint | {fingerprint}" in text
            and "max permission mode | default" in text,
            f"code={code} output={text}",
        )

        # A saved copy signed by another key is ignored.
        cache.write_text(next_out.strip())
        code, out, err = run(["policy", "show"], installed=pointer)
        (evidence / "show-poisoned-cache.txt").write_text(out + err)
        expect(
            "poisoned saved copy refuses a required pointer",
            code != 0
            and "no usable earlier copy is saved" in out + err
            and "max permission mode" not in out,
            f"code={code} output={out + err}",
        )

        # With no saved copy, the required pointer refuses and the optional one applies itself.
        cache.unlink()
        code, out, err = run(["policy", "show"], installed=pointer)
        expect(
            "required pointer with no copy refuses",
            code != 0 and "no usable earlier copy is saved" in out + err,
            f"code={code} output={out + err}",
        )
        code, out, err = run(["policy", "show"], installed=optional_pointer)
        (evidence / "show-optional.txt").write_text(out + err)
        text = out + err
        expect(
            "optional pointer applies the pointer itself",
            code == 0
            and "organization | Example Corp" in text
            and "max permission mode | none" in text
            and not cache.exists(),
            f"code={code} output={text}",
        )
        code, out, err = run(["policy", "check", str(optional_pointer)])
        expect(
            "draft check of an unreachable optional pointer is an error",
            code != 0 and "no usable earlier copy" not in out,
            f"code={code} output={out + err}",
        )

        # The TUI refuses to start while a required pointer has no usable copy.
        code, out, err = run([], installed=pointer, timeout=30)
        (evidence / "tui-refused.txt").write_text(out + err)
        expect(
            "TUI refuses to start without a usable policy",
            code != 0 and "no usable earlier copy is saved" in out + err,
            f"code={code} output={out + err}",
        )

        # The TUI starts under the downloaded cap while the URL serves the token.
        server = PolicyServer(port)
        server.serve(token.encode())
        env = dict(base_env)
        env["BATON_HOME"] = str(home)
        env["BATON_POLICY_FILE"] = str(pointer)
        pid = None
        master = None
        transcript = bytearray()
        exit_code = None
        passed = False
        try:
            pid, master = pty.fork()
            if pid == 0:
                os.chdir(work)
                os.execvpe(str(binary), [str(binary)], env)
            set_size(master, args.width, args.height)
            if not wait_for_screen(
                master, "Ask anything", args.timeout, args.width, args.height, transcript
            ):
                raise RuntimeError("TUI did not show the composer")
            pump(master, 1.0, transcript)
            if not wait_for_screen(
                master,
                "Example Corp policy caps permission mode at default",
                args.timeout,
                args.width,
                args.height,
                transcript,
            ):
                raise RuntimeError("the startup notice did not name the remote policy cap")
            text = screen_text(args.width, args.height, transcript)
            (evidence / "screen-tui.txt").write_text(text + "\n")
            expect(
                "TUI runs under the downloaded policy cap",
                "Example Corp policy caps permission mode at default" in text,
                text,
            )
            os.write(master, b"/quit\r")
            pump(master, 0.5, transcript)
            passed = True
        finally:
            if pid is not None and master is not None:
                if not passed:
                    try:
                        os.write(master, b"\x03\x03")
                        pump(master, 0.5, transcript)
                    except OSError:
                        pass
                exit_code = reap(pid, 5)
            (evidence / "transcript.raw").write_bytes(bytes(transcript))
        expect(
            "TUI exits cleanly after the cap notice",
            passed and exit_code == 0,
            f"exit_code={exit_code}",
        )
        expect(
            "TUI installed load saved the verified token",
            cache.is_file() and cache.read_text() == token,
            f"cache={cache.exists()}",
        )
        server.stop()
        server = None
        passed = True
        error = None
    except Exception as caught:  # noqa: BLE001
        passed = False
        error = str(caught)
    finally:
        if server is not None:
            server.stop()
        for name in ("policy.json", "pointer.json", "optional-pointer.json"):
            source = root / name
            if source.exists():
                (evidence / name).write_text(source.read_text())
        summary = {
            "passed": passed and error is None,
            "binary": binary_identity(binary),
            "steps": steps,
            "error": error,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
