import { describe, expect, it } from "bun:test";
import {
  INITIAL_VOICE_INPUT,
  beginVoice,
  cancelVoice,
  microphoneErrorText,
  retryVoice,
  voiceBusy,
  voiceElapsedText,
  voiceErrorHint,
  voiceInsertion,
  voiceRecordingStarted,
  voiceRecordingStopped,
  voiceRequestFailed,
  voiceTranscriptionDone,
  voiceTranscriptionFailed,
  type VoiceInputState,
} from "../src/workspace/voiceInput";
import type { VoiceClip } from "../src/workspace/voiceAudio";

const snapshot = { owner: "thread-1", draft: "hello ", caret: 6 };

function clip(text = "hello"): VoiceClip {
  return { audio: btoa(text), mime: "audio/wav", bytes: 8, durationMs: 1400 };
}

function recording(): { state: VoiceInputState; requestId: number } {
  const began = beginVoice(INITIAL_VOICE_INPUT, snapshot);
  if (!began.started || began.requestId === null) throw new Error("not started");
  const started = voiceRecordingStarted(began.state, began.requestId, 1000);
  return { state: started, requestId: began.requestId };
}

describe("voice input state machine", () => {
  it("walks idle to requesting to recording to transcribing to idle", () => {
    const began = beginVoice(INITIAL_VOICE_INPUT, snapshot);
    expect(began.started).toBe(true);
    expect(began.requestId).toBe(1);
    expect(began.state.phase).toBe("requesting");
    expect(began.state.snapshot).toEqual(snapshot);

    const started = voiceRecordingStarted(began.state, 1, 1000);
    expect(started.phase).toBe("recording");
    expect(started.recordingStartedAt).toBe(1000);

    const stopped = voiceRecordingStopped(started, 1, clip(), 2400);
    expect(stopped.phase).toBe("transcribing");
    expect(stopped.audio).toBe(btoa("hello"));
    expect(stopped.mime).toBe("audio/wav");
    expect(stopped.elapsedMs).toBe(1400);

    const done = voiceTranscriptionDone(stopped, 1);
    expect(done.phase).toBe("idle");
    expect(done.audio).toBeNull();
    expect(done.requestId).toBe(1);
  });

  it("drops a repeat click while requesting, recording, or transcribing", () => {
    const began = beginVoice(INITIAL_VOICE_INPUT, snapshot);
    expect(beginVoice(began.state, snapshot).started).toBe(false);
    const started = voiceRecordingStarted(began.state, 1, 1000);
    expect(beginVoice(started, snapshot).started).toBe(false);
    const stopped = voiceRecordingStopped(started, 1, clip(), 2000);
    expect(beginVoice(stopped, snapshot).started).toBe(false);
    expect(voiceBusy(began.state)).toBe(true);
    expect(voiceBusy(started)).toBe(false);
    expect(voiceBusy(stopped)).toBe(true);
    expect(voiceBusy(INITIAL_VOICE_INPUT)).toBe(false);
  });

  it("only settles the newest request id", () => {
    const began = beginVoice(INITIAL_VOICE_INPUT, snapshot);
    expect(voiceRecordingStarted(began.state, 99, 1000).phase).toBe("requesting");
    const started = voiceRecordingStarted(began.state, 1, 1000);
    expect(voiceRecordingStopped(started, 99, clip(), 2000).phase).toBe("recording");
    const stopped = voiceRecordingStopped(started, 1, clip(), 2000);
    expect(voiceTranscriptionDone(stopped, 99).phase).toBe("transcribing");
    expect(voiceTranscriptionFailed(stopped, 99, "late").phase).toBe("transcribing");
    expect(voiceTranscriptionDone(stopped, 1).phase).toBe("idle");
  });

  it("lets a failed recording replay its exact audio", () => {
    const { state, requestId } = recording();
    const stopped = voiceRecordingStopped(state, requestId, clip("replay me"), 2000);
    const failed = voiceTranscriptionFailed(
      stopped,
      requestId,
      "Speech to text needs an OpenAI API key or a local Whisper install.",
      "Add an OpenAI API key in Settings, or install whisper.cpp.",
    );
    expect(failed.phase).toBe("error");
    expect(failed.audio).toBe(btoa("replay me"));
    expect(failed.hint).toBe("Add an OpenAI API key in Settings, or install whisper.cpp.");

    const retried = retryVoice(failed);
    expect(retried.started).toBe(true);
    expect(retried.requestId).toBe(requestId + 1);
    expect(retried.state.phase).toBe("transcribing");
    expect(retried.state.audio).toBe(btoa("replay me"));
    expect(retried.state.error).toBeNull();
  });

  it("does not replay audio after a microphone failure", () => {
    const began = beginVoice(INITIAL_VOICE_INPUT, snapshot);
    const failed = voiceRequestFailed(
      began.state,
      1,
      "Microphone access is off. Allow it in Chrome and try again.",
    );
    expect(failed.phase).toBe("error");
    expect(failed.audio).toBeNull();
    expect(retryVoice(failed).started).toBe(false);
    expect(beginVoice(failed, snapshot).started).toBe(true);
  });

  it("turns an empty clip into a plain error without audio", () => {
    const { state, requestId } = recording();
    const stopped = voiceRecordingStopped(state, requestId, null, 2000);
    expect(stopped.phase).toBe("error");
    expect(stopped.error).toBe("That recording was empty.");
    expect(stopped.audio).toBeNull();
  });

  it("cancel bumps the request id so a late reply is dropped", () => {
    const { state } = recording();
    const cancelled = cancelVoice(state);
    expect(cancelled.phase).toBe("idle");
    expect(cancelled.requestId).toBe(2);
    expect(voiceRecordingStopped(state, 1, clip(), 2000).phase).toBe("transcribing");
    expect(cancelVoice(INITIAL_VOICE_INPUT)).toEqual(INITIAL_VOICE_INPUT);
  });
});

describe("voice transcript insertion", () => {
  it("inserts at the saved caret when the draft is unchanged", () => {
    const inserted = voiceInsertion(snapshot, { owner: "thread-1", draft: "hello " }, "world");
    expect(inserted).toEqual({ draft: "hello world", caret: 11 });
  });

  it("adds one space around the transcript when the caret touches words", () => {
    const inserted = voiceInsertion(
      { owner: "thread-1", draft: "hello world", caret: 5 },
      { owner: "thread-1", draft: "hello world" },
      "brave",
    );
    expect(inserted).toEqual({ draft: "hello brave world", caret: 11 });
  });

  it("appends when the draft changed since recording started", () => {
    const inserted = voiceInsertion(snapshot, { owner: "thread-1", draft: "hello there " }, "world");
    expect(inserted?.draft).toBe("hello there world");
  });

  it("never inserts into another thread or an empty transcript", () => {
    expect(voiceInsertion(snapshot, { owner: "thread-2", draft: "hello " }, "world")).toBeNull();
    expect(voiceInsertion(snapshot, { owner: "thread-1", draft: "hello " }, "   ")).toBeNull();
    expect(voiceInsertion(null, { owner: "thread-1", draft: "hello " }, "world")).toBeNull();
  });
});

describe("voice input copy", () => {
  it("names microphone denials in plain words", () => {
    expect(microphoneErrorText({ name: "NotAllowedError" })).toBe(
      "Microphone access is off. Allow it in Chrome and try again.",
    );
    expect(microphoneErrorText({ name: "NotFoundError" })).toBe(
      "No microphone was found. Connect one and try again.",
    );
    expect(microphoneErrorText(new Error("boom"))).toBe(
      "The microphone could not start. Try again.",
    );
    expect(microphoneErrorText(null)).toBe("The microphone could not start. Try again.");
  });

  it("reads the host hint from an error and formats the clock", () => {
    const error = Object.assign(new Error("nope"), { hint: "Add a key." });
    expect(voiceErrorHint(error)).toBe("Add a key.");
    expect(voiceErrorHint(new Error("nope"))).toBeNull();
    expect(voiceElapsedText(0)).toBe("0:00");
    expect(voiceElapsedText(9000)).toBe("0:09");
    expect(voiceElapsedText(65_000)).toBe("1:05");
  });
});
