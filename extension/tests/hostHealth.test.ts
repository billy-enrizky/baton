import { describe, expect, it } from "bun:test";
import { harnessPreviewModel, isTransportError } from "../src/workspace/hostHealth";

describe("host health helpers", () => {
  it("recognizes native messaging and worker transport errors", () => {
    expect(isTransportError("Error: native host timed out")).toBe(true);
    expect(isTransportError("native host disconnected")).toBe(true);
    expect(isTransportError("Specified native messaging host not found.")).toBe(true);
    expect(isTransportError("Could not establish connection. Receiving end does not exist.")).toBe(
      true,
    );
    expect(isTransportError("bridge error")).toBe(true);
    expect(isTransportError("no thread matches abc")).toBe(false);
    expect(isTransportError("not_permitted: read scope required")).toBe(false);
    expect(isTransportError("")).toBe(false);
  });

  it("picks remembered or target harness model immediately on harness switch", () => {
    expect(
      harnessPreviewModel({ model: "gpt-fixture" }, { model: "gpt-6.3-astra" }),
    ).toBe("gpt-6.3-astra");
    expect(harnessPreviewModel({ model: "claude-fixture" }, null)).toBe("claude-fixture");
    expect(harnessPreviewModel({ model: null }, undefined)).toBe("");
  });
});
