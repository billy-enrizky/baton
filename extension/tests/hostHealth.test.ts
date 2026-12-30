import { describe, expect, it } from "bun:test";
import {
  globalErrorBanner,
  harnessPreviewModel,
  initialHostHealth,
  isHelperMissingError,
  isHostDisconnectError,
  isTransportError,
  isWorkerSuspendError,
  reduceHostHealth,
  shouldRetryBootProbe,
  transportDetailMessage,
} from "../src/workspace/hostHealth";

describe("host health helpers", () => {
  it("recognizes native messaging and worker transport errors", () => {
    expect(isTransportError("Error: native host timed out")).toBe(true);
    expect(isTransportError("Error: native host ping timed out")).toBe(true);
    expect(isTransportError("native host disconnected")).toBe(true);
    expect(isTransportError("Native host has exited.")).toBe(true);
    expect(isTransportError("Error when communicating with the native messaging host.")).toBe(
      true,
    );
    expect(isTransportError("Specified native messaging host not found.")).toBe(true);
    expect(isTransportError("Could not establish connection. Receiving end does not exist.")).toBe(
      true,
    );
    expect(isTransportError("bridge error")).toBe(true);
    expect(isTransportError("no thread matches abc")).toBe(false);
    expect(isTransportError("not_permitted: read scope required")).toBe(false);
    expect(isTransportError("")).toBe(false);
  });

  it("shows plain helper copy instead of raw transport wording", () => {
    expect(transportDetailMessage("Error: native host ping timed out")).toBe(
      "Baton Helper is not responding.",
    );
    expect(transportDetailMessage("Specified native messaging host not found.")).toBe(
      "Baton Helper is not responding.",
    );
    expect(transportDetailMessage("no thread matches abc")).toBe("no thread matches abc");
  });

  it("keeps transport failures out of the page-level error banner", () => {
    expect(globalErrorBanner("Error: native host timed out")).toBeNull();
    expect(globalErrorBanner("Error: native host timed out (profiles)")).toBeNull();
    expect(globalErrorBanner("no thread matches abc")).toBe("no thread matches abc");
    expect(globalErrorBanner(null)).toBeNull();
  });

  it("treats a suspended service worker rejection as transient, not a disconnect", () => {
    const suspendError =
      "Error: A listener indicated an asynchronous response by returning true, but the message channel closed before a response was received";
    expect(isTransportError(suspendError)).toBe(true);
    expect(isWorkerSuspendError(suspendError)).toBe(true);
    expect(
      isWorkerSuspendError(
        "Error: The message port closed before a response was received.",
      ),
    ).toBe(true);
    expect(isWorkerSuspendError("Error: native host timed out")).toBe(false);
    expect(isHostDisconnectError(suspendError)).toBe(false);
    expect(
      isHostDisconnectError(
        "Error: The message port closed before a response was received.",
      ),
    ).toBe(false);
    const connected = reduceHostHealth(initialHostHealth, { type: "boot-connected" });
    const afterSuspend = reduceHostHealth(connected, {
      type: "transport-failed",
      detail: suspendError,
    });
    expect(afterSuspend).toBe(connected);
    expect(afterSuspend.bridge.kind).toBe("connected");
    expect(afterSuspend.transportFailures).toBe(0);
    expect(transportDetailMessage(suspendError)).toBe("Baton Helper is not responding.");
  });

  it("separates a missing helper manifest from ordinary transport failures", () => {
    expect(isHelperMissingError("Specified native messaging host not found.")).toBe(true);
    expect(isHelperMissingError("Error: native host timed out (profiles)")).toBe(false);
    expect(isHelperMissingError("native host unavailable")).toBe(false);
    expect(isHostDisconnectError("native host disconnected")).toBe(true);
    expect(isHostDisconnectError("native host unavailable")).toBe(true);
    expect(isHostDisconnectError("Native host has exited.")).toBe(true);
    expect(isHostDisconnectError("Error: native host timed out (profiles)")).toBe(false);
  });

  it("never flips a connected host on any number of command timeouts", () => {
    expect(initialHostHealth.booted).toBe(false);
    let state = reduceHostHealth(initialHostHealth, {
      type: "boot-failed",
      detail: "Specified native messaging host not found.",
    });
    expect(state.booted).toBe(true);
    expect(state.bridge).toEqual({
      kind: "unavailable",
      detail: "Specified native messaging host not found.",
      helperMissing: true,
    });

    // A stray successful command never leaves helper setup; only the helper
    // recovery action does.
    state = reduceHostHealth(state, { type: "transport-ok" });
    expect(state.bridge.kind).toBe("unavailable");
    state = reduceHostHealth(state, { type: "helper-probe-succeeded" });
    expect(state.bridge.kind).toBe("connected");

    const timeouts = [
      "Error: native host timed out (profiles)",
      "Error: native host timed out (project-pick-folder)",
      "Error: native host timed out (project-list)",
      "Error: native host timed out (threads)",
      "Error: native host timed out (status)",
    ];
    for (const detail of timeouts) {
      state = reduceHostHealth(state, { type: "transport-failed", detail });
      expect(state.bridge.kind).toBe("connected");
      expect(state.transportFailures).toBeGreaterThan(0);
      expect(state.transportFailures).toBeLessThanOrEqual(2);
    }
    // A late success settles the diagnostic counter without changing pages.
    state = reduceHostHealth(state, { type: "transport-ok" });
    expect(state.bridge.kind).toBe("connected");
    expect(state.transportFailures).toBe(0);

    // Only an explicit disconnect changes reachability.
    state = reduceHostHealth(state, {
      type: "transport-failed",
      detail: "Native host has exited.",
    });
    expect(state.bridge.kind).toBe("unavailable");
    if (state.bridge.kind === "unavailable") {
      expect(state.bridge.helperMissing).toBe(false);
    }
    state = reduceHostHealth(state, { type: "reconnect-start" });
    expect(state.bridge.kind).toBe("connecting");
    expect(state.booted).toBe(true);

    // The transport has already reset its port when it reports the host as
    // unavailable, so that counts as a disconnect rather than a slow command.
    state = reduceHostHealth(state, { type: "boot-connected" });
    state = reduceHostHealth(state, {
      type: "transport-failed",
      detail: "native host unavailable",
    });
    expect(state.bridge.kind).toBe("unavailable");
  });

  it("shows helper setup only for a missing manifest, never for a boot timeout", () => {
    const timedOut = reduceHostHealth(initialHostHealth, {
      type: "boot-failed",
      detail: "Error: native host timed out (profiles)",
    });
    expect(timedOut.bridge.kind).toBe("unavailable");
    if (timedOut.bridge.kind === "unavailable") {
      expect(timedOut.bridge.helperMissing).toBe(false);
    }
    expect(timedOut.booted).toBe(true);

    const connected = reduceHostHealth(timedOut, { type: "boot-connected" });
    const missing = reduceHostHealth(connected, {
      type: "transport-failed",
      detail: "Error: Specified native messaging host not found.",
    });
    expect(missing.bridge.kind).toBe("unavailable");
    if (missing.bridge.kind === "unavailable") {
      expect(missing.bridge.helperMissing).toBe(true);
    }
  });

  it("keeps the host state object stable while already healthy", () => {
    const connected = reduceHostHealth(initialHostHealth, { type: "boot-connected" });
    expect(connected.booted).toBe(true);
    expect(reduceHostHealth(connected, { type: "transport-ok" })).toBe(connected);
    const failedOnce = reduceHostHealth(connected, {
      type: "transport-failed",
      detail: "Error: native host timed out (profiles)",
    });
    expect(failedOnce.transportFailures).toBe(1);
    const recovered = reduceHostHealth(failedOnce, { type: "transport-ok" });
    expect(recovered.transportFailures).toBe(0);
    expect(recovered.bridge.kind).toBe("connected");
    expect(reduceHostHealth(recovered, { type: "transport-ok" })).toBe(recovered);
    const helperMissing = reduceHostHealth(initialHostHealth, {
      type: "boot-failed",
      detail: "Specified native messaging host not found.",
    });
    expect(reduceHostHealth(helperMissing, { type: "transport-ok" })).toBe(helperMissing);
  });

  it("bounds boot retries and stops as soon as the manifest is missing", () => {
    expect(shouldRetryBootProbe("Specified native messaging host not found.", 0)).toBe(false);
    expect(shouldRetryBootProbe("Error: native host timed out (status)", 0)).toBe(false);
    expect(shouldRetryBootProbe("native host unavailable", 0)).toBe(false);
    expect(shouldRetryBootProbe("native host disconnected", 0)).toBe(true);
    expect(
      shouldRetryBootProbe(
        "Error: The message port closed before a response was received.",
        0,
      ),
    ).toBe(true);
    expect(shouldRetryBootProbe("native host disconnected", 10)).toBe(true);
    expect(shouldRetryBootProbe("native host disconnected", 11)).toBe(false);
  });

  it("picks remembered or target harness model immediately on harness switch", () => {
    expect(
      harnessPreviewModel({ model: "gpt-fixture" }, { model: "gpt-6.3-astra" }),
    ).toBe("gpt-6.3-astra");
    expect(harnessPreviewModel({ model: "claude-fixture" }, null)).toBe("claude-fixture");
    expect(harnessPreviewModel({ model: null }, undefined)).toBe("");
  });
});
