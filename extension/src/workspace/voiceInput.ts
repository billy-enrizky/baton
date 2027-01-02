/// One explicit dictation lifecycle per composer scope: idle -> requesting
/// (microphone permission) -> recording -> transcribing -> idle. A failure
/// lands in `error` and keeps the recording's base64 audio, MIME, and draft
/// snapshot so Try again replays the exact clip; a microphone failure keeps
/// no audio so Try again asks for the microphone again. Only the newest
/// request id settles, a cancelled or late reply is dropped, and a transcript
/// never inserts into another thread or a draft that changed since recording
/// started.

import type { VoiceClip } from "./voiceAudio";

export type VoiceInputPhase =
  | "idle"
  | "requesting"
  | "recording"
  | "transcribing"
  | "error";

export type VoiceDraftSnapshot = {
  /// The composer slot the dictation started in (a thread id or the new-thread slot).
  owner: string;
  /// The draft text when the dictation started.
  draft: string;
  /// The caret offset in the draft, in UTF-16 code units.
  caret: number;
};

export type VoiceInputState = {
  phase: VoiceInputPhase;
  /// Monotonic id for the newest dictation; every await checks it.
  requestId: number;
  snapshot: VoiceDraftSnapshot | null;
  /// Base64 16 kHz mono PCM16 WAV kept for Try again, only after a stop.
  audio: string | null;
  mime: string | null;
  audioBytes: number;
  elapsedMs: number;
  /// Epoch milliseconds when recording started, for the elapsed clock.
  recordingStartedAt: number | null;
  error: string | null;
  hint: string | null;
};

export const INITIAL_VOICE_INPUT: VoiceInputState = {
  phase: "idle",
  requestId: 0,
  snapshot: null,
  audio: null,
  mime: null,
  audioBytes: 0,
  elapsedMs: 0,
  recordingStartedAt: null,
  error: null,
  hint: null,
};

export type VoiceBegin = {
  started: boolean;
  requestId: number | null;
  state: VoiceInputState;
};

/// Starts one dictation from idle or a failed state. A click while requesting,
/// recording, or transcribing is dropped.
export function beginVoice(
  state: VoiceInputState,
  snapshot: VoiceDraftSnapshot,
): VoiceBegin {
  if (state.phase !== "idle" && state.phase !== "error") {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: "requesting",
      requestId,
      snapshot,
      audio: null,
      mime: null,
      audioBytes: 0,
      elapsedMs: 0,
      recordingStartedAt: null,
      error: null,
      hint: null,
    },
  };
}

/// The microphone request failed before any audio was captured.
export function voiceRequestFailed(
  state: VoiceInputState,
  requestId: number,
  message: string,
  hint: string | null = null,
): VoiceInputState {
  if (state.requestId !== requestId || state.phase !== "requesting") return state;
  return { ...state, phase: "error", error: message, hint };
}

export function voiceRecordingStarted(
  state: VoiceInputState,
  requestId: number,
  now: number,
): VoiceInputState {
  if (state.requestId !== requestId || state.phase !== "requesting") return state;
  return {
    ...state,
    phase: "recording",
    recordingStartedAt: now,
    elapsedMs: 0,
    error: null,
    hint: null,
  };
}

/// Stop finalizes the clip once: a recording becomes transcribing with the
/// clip kept for Try again, and an empty or oversized clip is a plain error.
export function voiceRecordingStopped(
  state: VoiceInputState,
  requestId: number,
  clip: VoiceClip | null,
  now: number,
): VoiceInputState {
  if (state.requestId !== requestId || state.phase !== "recording") return state;
  const elapsedMs =
    state.recordingStartedAt === null
      ? 0
      : Math.max(0, now - state.recordingStartedAt);
  if (!clip) {
    return {
      ...state,
      phase: "error",
      elapsedMs,
      audio: null,
      mime: null,
      audioBytes: 0,
      error: "That recording was empty.",
      hint: "Try again and speak a little longer.",
    };
  }
  return {
    ...state,
    phase: "transcribing",
    elapsedMs: clip.durationMs,
    audio: clip.audio,
    mime: clip.mime,
    audioBytes: clip.bytes,
    error: null,
    hint: null,
  };
}

/// Try again after a transcription failure replays the same audio; after a
/// microphone failure there is no audio and the caller asks for the mic again.
export function retryVoice(state: VoiceInputState): VoiceBegin {
  if (state.phase !== "error" || state.audio === null || state.mime === null) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: { ...state, phase: "transcribing", requestId, error: null, hint: null },
  };
}

export function voiceTranscriptionFailed(
  state: VoiceInputState,
  requestId: number,
  message: string,
  hint: string | null = null,
): VoiceInputState {
  if (state.requestId !== requestId || state.phase !== "transcribing") return state;
  return { ...state, phase: "error", error: message, hint };
}

export function voiceTranscriptionDone(
  state: VoiceInputState,
  requestId: number,
): VoiceInputState {
  if (state.requestId !== requestId || state.phase !== "transcribing") return state;
  return { ...INITIAL_VOICE_INPUT, requestId };
}

/// Cancel leaves every busy state at once and bumps the request id so a late
/// microphone or transcription reply is dropped.
export function cancelVoice(state: VoiceInputState): VoiceInputState {
  if (state.phase === "idle") return state;
  return { ...INITIAL_VOICE_INPUT, requestId: state.requestId + 1 };
}

/// Loading phases show the shared spinner and set aria-busy; recording is an
/// active capture with a Stop control, so it is not a loading state.
export function voiceBusy(state: VoiceInputState): boolean {
  return state.phase === "requesting" || state.phase === "transcribing";
}

export type VoiceInsertion = { draft: string; caret: number };

/// Inserts the transcript into the current draft at the saved caret when the
/// draft is unchanged, or appends it when the draft changed meanwhile. Returns
/// null when the composer belongs to another thread or the transcript is empty.
export function voiceInsertion(
  snapshot: VoiceDraftSnapshot | null,
  current: { owner: string; draft: string },
  transcript: string,
): VoiceInsertion | null {
  if (!snapshot || snapshot.owner !== current.owner) return null;
  const text = transcript.trim();
  if (!text) return null;
  const unchanged = current.draft === snapshot.draft;
  const caret = unchanged
    ? Math.min(Math.max(snapshot.caret, 0), current.draft.length)
    : current.draft.length;
  const before = current.draft.slice(0, caret);
  const after = current.draft.slice(caret);
  const lead = before.length > 0 && !/\s$/.test(before) ? " " : "";
  const trail = after.length > 0 && !/^\s/.test(after) ? " " : "";
  const draft = `${before}${lead}${text}${trail}${after}`;
  return { draft, caret: before.length + lead.length + text.length };
}

/// Plain microphone failure copy; never shows a browser error code.
export function microphoneErrorText(caught: unknown): string {
  const name =
    typeof caught === "object" && caught !== null && "name" in caught
      ? String((caught as { name?: unknown }).name ?? "")
      : "";
  if (name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError") {
    return "Microphone access is off. Allow it in Chrome and try again.";
  }
  if (name === "NotFoundError" || name === "DevicesNotFoundError") {
    return "No microphone was found. Connect one and try again.";
  }
  if (name === "NotReadableError" || name === "TrackStartError") {
    return "The microphone is busy in another app. Close it and try again.";
  }
  return "The microphone could not start. Try again.";
}

/// The host's plain hint attached to a failed `speech-transcribe` error.
export function voiceErrorHint(caught: unknown): string | null {
  if (typeof caught !== "object" || caught === null || !("hint" in caught)) return null;
  const hint = (caught as { hint?: unknown }).hint;
  return typeof hint === "string" && hint.trim() !== "" ? hint : null;
}

/// The recording clock: whole seconds under a minute, then m:ss.
export function voiceElapsedText(elapsedMs: number): string {
  const seconds = Math.max(0, Math.floor(elapsedMs / 1000));
  if (seconds < 60) return `0:${String(seconds).padStart(2, "0")}`;
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
