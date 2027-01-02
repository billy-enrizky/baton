/// Live microphone capture for composer dictation. Web Audio records Float32
/// chunks at the audio context's own rate; stop() returns the 16 kHz mono
/// PCM16 WAV clip the host transcribes, and cancel() releases the microphone
/// without producing a clip. One capture exists at a time and the recorder
/// stops itself at the two-minute cap.

import { encodeVoiceClip, VOICE_MAX_MS, type VoiceClip } from "./voiceAudio";

export type VoiceCapture = {
  /// Finalizes the recording and releases the microphone.
  stop: () => VoiceClip | null;
  /// Releases the microphone and discards the audio.
  cancel: () => void;
};

type AudioContextCtor = typeof AudioContext;

function audioContextCtor(): AudioContextCtor {
  const candidate =
    window.AudioContext ??
    (window as unknown as { webkitAudioContext?: AudioContextCtor }).webkitAudioContext;
  if (!candidate) throw new Error("Web Audio is not available");
  return candidate;
}

export async function startVoiceCapture(options: {
  onLimit?: () => void;
} = {}): Promise<VoiceCapture> {
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: {
      channelCount: 1,
      echoCancellation: true,
      noiseSuppression: true,
    },
  });
  const Context = audioContextCtor();
  const context = new Context();
  const source = context.createMediaStreamSource(stream);
  const processor = context.createScriptProcessor(4096, 1, 1);
  const sink = context.createGain();
  sink.gain.value = 0;
  const chunks: Float32Array[] = [];
  let released = false;
  let limitFired = false;
  let limitTimer: ReturnType<typeof setTimeout> | null = null;

  const release = () => {
    if (released) return;
    released = true;
    if (limitTimer !== null) {
      clearTimeout(limitTimer);
      limitTimer = null;
    }
    processor.onaudioprocess = null;
    try {
      source.disconnect();
      processor.disconnect();
      sink.disconnect();
    } catch {
      // Already disconnected by the browser.
    }
    for (const track of stream.getTracks()) track.stop();
    void context.close().catch(() => undefined);
  };

  processor.onaudioprocess = (event) => {
    if (released) return;
    const input = event.inputBuffer.getChannelData(0);
    chunks.push(new Float32Array(input));
  };
  source.connect(processor);
  processor.connect(sink);
  sink.connect(context.destination);
  if (context.state === "suspended") {
    await context.resume().catch(() => undefined);
  }
  limitTimer = setTimeout(() => {
    if (limitFired || released) return;
    limitFired = true;
    options.onLimit?.();
  }, VOICE_MAX_MS);

  const sampleRate = context.sampleRate;
  return {
    stop() {
      if (released) return null;
      release();
      return encodeVoiceClip(chunks, sampleRate);
    },
    cancel() {
      release();
      chunks.length = 0;
    },
  };
}
