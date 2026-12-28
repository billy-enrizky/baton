import { describe, expect, test } from "bun:test";
import {
  HOST_PROTOCOL_REQUIRED,
  hostUpdateState,
  parseHostPing,
  updateAppliedMessage,
  type UpdateCheckResult,
} from "../src/workspace/updateModel";

const current: UpdateCheckResult = {
  ok: true,
  current: "0.4.404",
  latest: "0.4.404",
  available: false,
  mode: "auto",
  feed: "https://example.com/update-manifest.json",
  eligible: true,
  message: "Baton Helper is up to date.",
};

describe("helper update model", () => {
  test("reads the host protocol and version from a ping result", () => {
    expect(
      parseHostPing({ pong: true, version: "0.4.404", protocol: 1, commit: "abc" }),
    ).toEqual({ version: "0.4.404", protocol: 1 });
    expect(parseHostPing({ pong: true })).toEqual({ version: null, protocol: null });
    expect(parseHostPing(null)).toEqual({ version: null, protocol: null });
  });

  test("hides the update row when the helper answers and is current", () => {
    const state = hostUpdateState(
      { version: "0.4.404", protocol: HOST_PROTOCOL_REQUIRED },
      current,
    );
    expect(state.kind).toBe("none");
    expect(state.actionLabel).toBeNull();
  });

  test("asks for an update when the helper protocol is older than this page needs", () => {
    const state = hostUpdateState(
      { version: "0.4.1", protocol: HOST_PROTOCOL_REQUIRED - 1 },
      current,
    );
    expect(state.kind).toBe("protocol");
    expect(state.message).toContain("newer Baton Helper");
    expect(state.actionLabel).toBe("Update helper");
  });

  test("offers an available update only when the helper can replace itself", () => {
    const available = hostUpdateState(
      { version: "0.4.404", protocol: 1 },
      { ...current, available: true, latest: "0.4.405" },
    );
    expect(available.kind).toBe("available");
    expect(available.message).toBe("Baton Helper 0.4.405 is available.");

    const managed = hostUpdateState(
      { version: "0.4.404", protocol: 1 },
      { ...current, available: true, latest: "0.4.405", eligible: false },
    );
    expect(managed.kind).toBe("none");
  });

  test("names the result of applying an update in plain language", () => {
    expect(updateAppliedMessage({ updated: true })).toBe(
      "Baton Helper updated. Restart Baton to use the new version.",
    );
    expect(updateAppliedMessage({ updated: false })).toBe(
      "Baton Helper is already up to date.",
    );
    expect(updateAppliedMessage({ updated: false, message: "Homebrew manages this install." })).toBe(
      "Homebrew manages this install.",
    );
  });
});
