/// Pure audio math for composer dictation: merge captured Float32 chunks,
/// resample them to 16 kHz mono, encode a PCM16 WAV, and base64 it for the
/// host `speech-transcribe` request.

export const VOICE_SAMPLE_RATE = 16000;
export const VOICE_MAX_MS = 120_000;
export const VOICE_MAX_BYTES = 8 * 1024 * 1024;

export type VoiceClip = {
  /// Base64 of the WAV bytes, the host request's `audio_base64`.
  audio: string;
  mime: "audio/wav";
  bytes: number;
  durationMs: number;
};

export function mergeChunks(chunks: Float32Array[]): Float32Array {
  let length = 0;
  for (const chunk of chunks) length += chunk.length;
  const merged = new Float32Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.length;
  }
  return merged;
}

/// Resamples mono Float32 samples to 16 kHz with a box filter, so a 44.1 or
/// 48 kHz capture becomes one 16 kHz mono track. Rates at or below 16 kHz pass
/// through unchanged.
export function downsampleTo16k(samples: Float32Array, inputRate: number): Float32Array {
  if (!(inputRate > VOICE_SAMPLE_RATE) || samples.length === 0) return samples;
  const ratio = inputRate / VOICE_SAMPLE_RATE;
  const length = Math.floor(samples.length / ratio);
  const output = new Float32Array(length);
  for (let index = 0; index < length; index += 1) {
    const start = Math.floor(index * ratio);
    const end = Math.min(Math.floor((index + 1) * ratio), samples.length);
    let sum = 0;
    let count = 0;
    for (let sample = start; sample < end; sample += 1) {
      sum += samples[sample] ?? 0;
      count += 1;
    }
    output[index] = count > 0 ? sum / count : 0;
  }
  return output;
}

/// A 44-byte RIFF/WAVE header over signed 16-bit little-endian mono samples.
export function encodeWavPcm16(
  samples: Float32Array,
  sampleRate = VOICE_SAMPLE_RATE,
): Uint8Array {
  const bytes = new Uint8Array(44 + samples.length * 2);
  const view = new DataView(bytes.buffer);
  const ascii = (offset: number, text: string) => {
    for (let index = 0; index < text.length; index += 1) {
      view.setUint8(offset + index, text.charCodeAt(index));
    }
  };
  ascii(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  ascii(8, "WAVE");
  ascii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  ascii(36, "data");
  view.setUint32(40, samples.length * 2, true);
  for (let index = 0; index < samples.length; index += 1) {
    const sample = Math.max(-1, Math.min(1, samples[index] ?? 0));
    view.setInt16(
      44 + index * 2,
      sample < 0 ? Math.round(sample * 0x8000) : Math.round(sample * 0x7fff),
      true,
    );
  }
  return bytes;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 8192;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return btoa(binary);
}

/// The host request clip: resampled to 16 kHz mono PCM16 WAV and base64. Null
/// when the capture is empty or larger than the 8 MiB host cap.
export function encodeVoiceClip(chunks: Float32Array[], inputRate: number): VoiceClip | null {
  const samples = downsampleTo16k(mergeChunks(chunks), inputRate);
  if (samples.length === 0) return null;
  const bytes = encodeWavPcm16(samples);
  if (bytes.length > VOICE_MAX_BYTES) return null;
  return {
    audio: bytesToBase64(bytes),
    mime: "audio/wav",
    bytes: bytes.length,
    durationMs: Math.round((samples.length / VOICE_SAMPLE_RATE) * 1000),
  };
}
