# Speech to text

## Sub-features

- `src/speech.rs` owns one host transcription backend shared by the TUI, the extension, and later the mobile app. `speech-transcribe` (scope `operate`) takes `{ audio_base64, mime, language? }`, accepts `audio/wav`, `audio/webm`, `audio/ogg`, `audio/mp4`, and `audio/mpeg`, caps decoded audio at 8 MiB, validates base64 and MIME before any backend call, and returns `{ text, backend, model? }`.
- Backend order: local whisper.cpp when `BATON_WHISPER_BIN` (or `whisper-cli`/`whisper` on PATH) and a model (`BATON_WHISPER_MODEL`, `~/.cache/whisper/ggml-base.en.bin`, `~/.cache/whisper/ggml-base.bin`) exist, run with `-m <model> -f <file> -nt -otxt` on a private temp file with bounded output and a 120 second timeout; then OpenAI-compatible `POST {endpoint}/audio/transcriptions` multipart using the resolved Codex profile, bearer key, 60 second timeout, no redirects, 2 MiB response cap. A standard `whisper-cli` build decodes only wav, ogg, and mp3, so WebM and MP4 clips skip Whisper and go to the configured endpoint, or fail with a plain `unsupported_audio` error naming WebM or MP4 when only Whisper is installed. The endpoint and credential come from the same Codex resolution as a harness spawn: `provider_auth_env` precedence (inline key, key variable, recipe `apiEnv`, cached `apiKeyCommand`), the saved endpoint or `apiEnv`, then inherited `OPENAI_BASE_URL` (and `AZURE_OPENAI_ENDPOINT` for Azure) before the public default. With neither backend available the plain error is `Speech to text needs an OpenAI API key or a local Whisper install.` and the hint is `Add an OpenAI API key in Settings, or install whisper.cpp.`
- Every request writes a `speech.transcribe` audit row from the worker that ran it, so the row exists even when the UI exits before the result is shown. The row stores the real result (`ok` or `error`) and readable `metadata` (`backend`, `bytes`, `duration_ms`); the audio and the transcript never enter the audit log, status payloads, or logs.
- TUI: `/voice` records until Enter or the 240 second cap, `/voice N` records for N seconds (1 to 240), and `/voice <path>` (optionally quoted, keeping inner whitespace) transcribes an existing file. 240 seconds of 16 kHz mono PCM16 stays under the 8 MiB clip cap. The recorder comes from `BATON_VOICE_RECORDER` (an argv prefix taking the output path), otherwise `ffmpeg` (avfoundation on macOS, pulse on Linux, dshow on Windows), Linux `arecord`, then `rec` and `sox`. Recording shows the composer hint `recording voice input | enter stops, esc cancels` (or `recording voice input for <N>s | ...` for `/voice N`) and stops its own child and any descendant still in its process group; `transcribing voice input...` shows the TUI spinner; Esc cancels a live recording and cancels a transcription in flight; failure keeps the draft and prints a plain notice. `/voice` is in the slash help, choices, and completion.
- The TUI keeps the recorder child and its temporary clip owned until the worker that stops it finishes: Enter or the auto-stop timer hands the recorder to the stop-and-transcribe worker, Esc hands a recording to a cleanup worker, and shutdown cancels the transcription, stops any recorder it still owns, deletes the temp clip, and joins every voice worker before exit.
- Extension: the composer footer has a `data-action="dictate"` microphone control. `voiceInput.ts` owns the explicit lifecycle `idle -> requesting -> recording -> transcribing -> idle` with `error`; recording shows a static Stop square and tabular elapsed clock (no spinner, no `aria-busy`), requesting and transcribing show the shared `Spinner` with `aria-busy`, and `Transcribing...` carries its own spinner. A `Cancel` control (`data-action="cancel-dictate"`) sits beside the microphone in requesting, recording, and transcribing as well as in the error panel, and calls `cancelDictation`, which releases the capture and invalidates late replies. `startVoiceCapture` releases the microphone and closes the audio context when capture setup throws after the grant. The clip is 16 kHz mono PCM16 WAV (downsampled by box filter, 2 minute cap, 8 MiB cap). Success inserts at the saved caret when the draft is unchanged (append when the draft changed) and refocuses the composer; a host error stays inline with `role="alert"` and `Try again` replays the exact base64 audio; a microphone denial keeps no audio so `Try again` requests the microphone again; `Cancel` discards the clip and bumps the request id. `speech-transcribe` has a 180 second transport deadline (`SPEECH_TIMEOUT_MS`), past the slowest backend (Whisper 120 s) plus reply overhead. A reply for an older request id or another composer owner never inserts.

## How to get to it (user POV)

In the TUI type `/voice`, speak, then press Enter (or wait for the 240 second cap); or type `/voice 5` for a timed recording, or `/voice clip.wav` to transcribe an existing file. In the extension click the microphone control in the composer footer, speak, click Stop, wait for `Transcribing...`, and the text lands at the caret in the draft. Cancel beside the microphone discards a recording or a pending transcription. If transcription fails, the plain error and hint sit above the composer with `Try again` and `Cancel`.

## Driving it with the PTY/CLI harness

```sh
python3 .agents/skills/verify-baton/scripts/voice_probe.py
python3 .agents/skills/verify-baton/scripts/slash_sweep.py --fresh --only /voice
cargo test --locked --lib speech::tests
cargo test --locked --lib tui::voice::tests
```

`voice_probe.py` sets its own fake recorder and fake whisper binary inside its temp home, so no shell export is needed. It runs a real PTY TUI: `/voice` records, Enter stops the child and the descendant left in its process group and inserts the transcript, `/voice <path>` skips the recorder, `/voice 1` auto-stops on its own timer, Esc cancels without transcribing, `/voice 0` and a missing file report plain reasons, and the audit rows name `speech.transcribe` with the real result and metadata (`backend`, `bytes`, `duration_ms`) and never the transcript text or audio.

## Driving it in real Chrome

```sh
cd extension
bun run typecheck && bun run lint
BATON_NO_STORE_OPEN=1 bun run test
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e launches Chrome with `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream`, wraps `chrome.runtime.sendMessage` for `speech-transcribe`, and proves: a denied microphone shows `Microphone access is off. Allow it in Chrome and try again.` with no audio and Try again records; recording shows the Stop control (`aria-label="Stop dictation"`), elapsed clock, active Cancel, and no spinner or `aria-busy`; clicking Cancel during recording returns to idle with no transcription request and keeps the draft; clicking Cancel while transcribing drops the late reply; stopping shows `Transcribing...` with `aria-busy="true"`, a button spinner, and a status spinner; the held request carries a base64 WAV (`UklGR...`); the transcript inserts at the saved caret (`Hello spoken words world`), refocuses the composer, and saves the draft; a host error shows the plain message and hint inline with `role="alert"` and Try again replays the byte-identical audio; Cancel clears the error and keeps the draft; and switching threads while the transcript waits drops the late reply. `BATON_E2E_DICTATE_RACE_SCREENSHOT` captures the transcribing state at 1448x1018.

## Gotchas

- Extension pages call `navigator.mediaDevices.getUserMedia` directly; the test profile grants it with the fake UI flag. A real install shows Chrome's microphone prompt the first time, and the denial copy names the Chrome permission rather than a DOMException name.
- The recording phase is intentionally not a loading state: the button swaps to a Stop control and clears `aria-busy` so the shared busy-state audit (`busyAudit.ts`) never sees an `aria-busy` element without a spinner. Only `requesting` and `transcribing` show the spinner and set `aria-busy`.
- The status bar in `local_docs/verification/extension-voice-input-state-machine` bounds request ids to 0..3 so TLC terminates; the TUI model bounds request ids too and bounds pending cleanup workers so the cleanup-ownership invariants stay finite. Real ids and counts are unbounded.
- Never put the audio bytes, transcript text, or a key in an audit row, error message, or log line. The host errors only carry a plain message and hint.
- The TUI recorder child leads its own process group on Unix and the group id is saved at spawn. Stopping sends `q`, then signals the group, and after the leader is reaped it still sends `SIGTERM` and then `SIGKILL` to the remaining group, so a `BATON_VOICE_RECORDER` wrapper that exits before its child cannot leave a microphone open. `BATON_VOICE_RECORDER` wins over every platform default so the probe stays hermetic.
- The TUI tests clear `CODEX_HOME` and the `OPENAI_*` variables wherever they need the "no backend" path, because `~/.codex/auth.json` can otherwise contribute a Codex API key through the harness config.
