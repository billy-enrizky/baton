import { describe, expect, it } from "bun:test";
import {
  VOICE_SAMPLE_RATE,
  bytesToBase64,
  downsampleTo16k,
  encodeVoiceClip,
  encodeWavPcm16,
  mergeChunks,
} from "../src/workspace/voiceAudio";

function ascii(bytes: Uint8Array, start: number, length: number): string {
  return String.fromCharCode(...bytes.subarray(start, start + length));
}

describe("voice audio", () => {
  it("merges captured chunks in order", () => {
    const merged = mergeChunks([new Float32Array([0.1, 0.2]), new Float32Array([0.3])]);
    expect(Array.from(merged)).toEqual([Math.fround(0.1), Math.fround(0.2), Math.fround(0.3)]);
    expect(mergeChunks([]).length).toBe(0);
  });

  it("downsamples a 48 kHz capture to 16 kHz with a box average", () => {
    const input = new Float32Array(4800);
    for (let index = 0; index < input.length; index += 1) input[index] = index % 3;
    const output = downsampleTo16k(input, 48000);
    expect(output.length).toBe(1600);
    for (const sample of output) expect(sample).toBeCloseTo(1, 5);
    expect(downsampleTo16k(input, 8000)).toBe(input);
  });

  it("writes a PCM16 mono WAV header and clamped samples", () => {
    const bytes = encodeWavPcm16(new Float32Array([0, 1, -1, 0.5]), 16000);
    expect(bytes.length).toBe(44 + 8);
    expect(ascii(bytes, 0, 4)).toBe("RIFF");
    expect(ascii(bytes, 8, 4)).toBe("WAVE");
    expect(ascii(bytes, 12, 4)).toBe("fmt ");
    expect(ascii(bytes, 36, 4)).toBe("data");
    const view = new DataView(bytes.buffer);
    expect(view.getUint32(4, true)).toBe(36 + 8);
    expect(view.getUint16(20, true)).toBe(1);
    expect(view.getUint16(22, true)).toBe(1);
    expect(view.getUint32(24, true)).toBe(16000);
    expect(view.getUint32(28, true)).toBe(32000);
    expect(view.getUint16(34, true)).toBe(16);
    expect(view.getUint32(40, true)).toBe(8);
    expect(view.getInt16(44, true)).toBe(0);
    expect(view.getInt16(46, true)).toBe(32767);
    expect(view.getInt16(48, true)).toBe(-32768);
    expect(view.getInt16(50, true)).toBe(16384);
  });

  it("base64 encodes bytes the btoa way", () => {
    const bytes = new Uint8Array([0, 1, 2, 250, 251, 252]);
    expect(bytesToBase64(bytes)).toBe(btoa(String.fromCharCode(...bytes)));
  });

  it("encodes the 16 kHz clip the host transcribes", () => {
    const clip = encodeVoiceClip([new Float32Array(16000).fill(0.25)], 48000);
    expect(clip?.mime).toBe("audio/wav");
    expect(clip?.durationMs).toBe(333);
    expect(clip?.bytes).toBe(44 + 5333 * 2);
    const decoded = atob(clip?.audio ?? "");
    expect(decoded.slice(0, 4)).toBe("RIFF");
    expect(clip?.bytes).toBe(decoded.length);
  });

  it("refuses an empty capture", () => {
    expect(encodeVoiceClip([], 48000)).toBeNull();
    expect(encodeVoiceClip([new Float32Array(0)], 48000)).toBeNull();
    expect(VOICE_SAMPLE_RATE).toBe(16000);
  });
});
