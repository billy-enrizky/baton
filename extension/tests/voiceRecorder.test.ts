import { afterAll, describe, expect, test } from "bun:test";
import { startVoiceCapture } from "../src/workspace/voiceRecorder";

class FakeAudioContext {
  static failOnSource = false;
  static instances: FakeAudioContext[] = [];
  state = "running";
  sampleRate = 48000;
  destination = {};
  closed = false;

  constructor() {
    FakeAudioContext.instances.push(this);
  }

  createMediaStreamSource() {
    if (FakeAudioContext.failOnSource) {
      throw new Error("source node failed");
    }
    return { connect() {}, disconnect() {} };
  }

  createScriptProcessor() {
    return { connect() {}, disconnect() {}, onaudioprocess: null };
  }

  createGain() {
    return { gain: { value: 0 }, connect() {}, disconnect() {} };
  }

  async resume() {}

  async close() {
    this.closed = true;
  }
}

function fakeStream() {
  const track = { stopped: false, stop() { this.stopped = true; } };
  return {
    track,
    stream: { getTracks: () => [track] } as unknown as MediaStream,
  };
}

const previous = {
  window: globalThis.window,
  navigator: globalThis.navigator,
};

afterAll(() => {
  Object.assign(globalThis, previous);
});

function installMicrophone(stream: MediaStream) {
  Object.assign(globalThis, {
    window: { AudioContext: FakeAudioContext },
    navigator: {
      mediaDevices: { getUserMedia: async () => stream },
    },
  });
}

describe("voice recorder", () => {
  test("releases the microphone when capture setup throws", async () => {
    const { stream, track } = fakeStream();
    installMicrophone(stream);
    FakeAudioContext.failOnSource = true;
    FakeAudioContext.instances = [];
    await expect(startVoiceCapture()).rejects.toThrow("source node failed");
    expect(track.stopped).toBe(true);
    expect(FakeAudioContext.instances.every((context) => context.closed)).toBe(true);
    FakeAudioContext.failOnSource = false;
  });

  test("a normal capture stops its tracks and closes its context", async () => {
    const { stream, track } = fakeStream();
    installMicrophone(stream);
    FakeAudioContext.instances = [];
    const capture = await startVoiceCapture();
    expect(track.stopped).toBe(false);
    capture.cancel();
    expect(track.stopped).toBe(true);
    expect(FakeAudioContext.instances.every((context) => context.closed)).toBe(true);
  });
});
