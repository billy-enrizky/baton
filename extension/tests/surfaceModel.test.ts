import { describe, expect, it } from "bun:test";
import {
  initialHostHealth,
  reduceHostHealth,
  type HostHealthState,
} from "../src/workspace/hostHealth";
import { workspaceSurface, type SurfaceInput } from "../src/workspace/surfaceModel";

const HELPER_MISSING = "Error: Specified native messaging host not found.";
const PROFILES_TIMEOUT = "Error: native host timed out (profiles)";
const PICK_TIMEOUT = "Error: native host timed out (project-pick-folder)";

function surfaceInput(overrides: Partial<SurfaceInput> = {}): SurfaceInput {
  return {
    booted: false,
    bridge: "connecting",
    helperMissing: false,
    workspaceOpen: false,
    hasThread: false,
    hasMessages: false,
    workspaceSection: "threads",
    providerOnboardingDismissed: false,
    tourActive: false,
    ...overrides,
  };
}

function fromHealth(
  health: HostHealthState,
  overrides: Partial<SurfaceInput> = {},
): SurfaceInput {
  return surfaceInput({
    booted: health.booted,
    bridge: health.bridge.kind,
    helperMissing:
      health.bridge.kind === "unavailable" ? health.bridge.helperMissing : false,
    ...overrides,
  });
}

const helperHealth = reduceHostHealth(initialHostHealth, {
  type: "boot-failed",
  detail: HELPER_MISSING,
});
const connectedHealth = reduceHostHealth(initialHostHealth, {
  type: "boot-connected",
});
const timeoutHealth = reduceHostHealth(initialHostHealth, {
  type: "boot-failed",
  detail: PROFILES_TIMEOUT,
});

describe("workspace surface phase", () => {
  it("starts in boot with a minimal shell and no workspace", () => {
    const surface = workspaceSurface(surfaceInput());
    expect(surface.phase).toBe("boot");
    expect(surface.bootPending).toBe(true);
    expect(surface.minimalShell).toBe(true);
    expect(surface.chooseProjectView).toBe(false);
    expect(surface.helperVisible).toBe(false);
    expect(surface.transcriptVisible).toBe(false);
    expect(surface.workspaceReady).toBe(false);
  });

  it("keeps a restored thread on the boot surface instead of flashing the workspace", () => {
    const surface = workspaceSurface(
      surfaceInput({ workspaceOpen: true, hasThread: true }),
    );
    expect(surface.phase).toBe("boot");
    expect(surface.minimalShell).toBe(true);
    expect(surface.transcriptVisible).toBe(false);
    expect(surface.workspaceReady).toBe(false);
  });

  it("shows helper setup for a missing manifest even with a restored thread", () => {
    const surface = workspaceSurface(
      fromHealth(helperHealth, { workspaceOpen: true, hasThread: true }),
    );
    expect(surface.phase).toBe("helper");
    expect(surface.helperVisible).toBe(true);
    expect(surface.minimalShell).toBe(true);
    expect(surface.chooseProjectView).toBe(false);
    expect(surface.workspaceReady).toBe(false);
  });

  it("keeps helper setup over onboarding when the onboarding state is also set", () => {
    const surface = workspaceSurface(
      fromHealth(helperHealth, { workspaceOpen: true, workspaceSection: "threads" }),
    );
    expect(surface.phase).toBe("helper");
    expect(surface.firstRunLanding).toBe(false);
  });

  it("never leaves the current surface on command timeouts while connected", () => {
    let health = connectedHealth;
    health = reduceHostHealth(health, {
      type: "transport-failed",
      detail: PROFILES_TIMEOUT,
    });
    health = reduceHostHealth(health, {
      type: "transport-failed",
      detail: PICK_TIMEOUT,
    });
    expect(health.bridge.kind).toBe("connected");

    const chooser = workspaceSurface(fromHealth(health));
    expect(chooser.phase).toBe("chooser");
    const workspace = workspaceSurface(
      fromHealth(health, {
        workspaceOpen: true,
        hasThread: true,
        hasMessages: true,
      }),
    );
    expect(workspace.phase).toBe("workspace");
    expect(workspace.workspaceReady).toBe(true);
  });

  it("sends a non-helper boot timeout to the chooser or workspace, never helper", () => {
    expect(timeoutHealth.booted).toBe(true);
    if (timeoutHealth.bridge.kind !== "unavailable") {
      throw new Error("expected the boot timeout to settle unavailable");
    }
    expect(timeoutHealth.bridge.helperMissing).toBe(false);

    const chooser = workspaceSurface(fromHealth(timeoutHealth));
    expect(chooser.phase).toBe("chooser");
    expect(chooser.helperVisible).toBe(false);

    const saved = workspaceSurface(
      fromHealth(timeoutHealth, { workspaceOpen: true, hasThread: true }),
    );
    expect(saved.phase).toBe("workspace");
    expect(saved.helperVisible).toBe(false);
    expect(saved.workspaceReady).toBe(false);
  });

  it("leaves helper only through a real status probe", () => {
    const recovered = reduceHostHealth(helperHealth, {
      type: "helper-probe-succeeded",
    });
    expect(recovered.bridge.kind).toBe("connected");
    expect(workspaceSurface(fromHealth(recovered)).phase).toBe("chooser");

    // A stray success from another request leaves the helper screen intact.
    const stray = reduceHostHealth(helperHealth, { type: "transport-ok" });
    expect(stray).toBe(helperHealth);
    expect(workspaceSurface(fromHealth(stray)).phase).toBe("helper");

    // A late boot reply is not a helper recovery either: only the helper
    // probe may clear a missing manifest.
    const staleBootReply = reduceHostHealth(helperHealth, { type: "boot-connected" });
    expect(staleBootReply).toBe(helperHealth);
    expect(workspaceSurface(fromHealth(staleBootReply)).phase).toBe("helper");
  });

  it("advances once after helper recovery and stays put", () => {
    const first = reduceHostHealth(helperHealth, {
      type: "helper-probe-succeeded",
    });
    const second = reduceHostHealth(first, { type: "helper-probe-succeeded" });
    expect(second).toEqual(first);
    expect(workspaceSurface(fromHealth(first)).phase).toBe("chooser");
    expect(workspaceSurface(fromHealth(second)).phase).toBe("chooser");
  });

  it("moves from chooser to onboarding, then to workspace on dismissal", () => {
    const chooser = workspaceSurface(fromHealth(connectedHealth));
    expect(chooser.phase).toBe("chooser");

    const onboarding = workspaceSurface(
      fromHealth(connectedHealth, { workspaceOpen: true }),
    );
    expect(onboarding.phase).toBe("onboarding");
    expect(onboarding.firstRunLanding).toBe(true);
    expect(onboarding.minimalShell).toBe(true);
    expect(onboarding.workspaceReady).toBe(false);

    const dismissed = workspaceSurface(
      fromHealth(connectedHealth, {
        workspaceOpen: true,
        providerOnboardingDismissed: true,
      }),
    );
    expect(dismissed.phase).toBe("workspace");
    expect(dismissed.firstRunLanding).toBe(false);
    expect(dismissed.workspaceReady).toBe(true);
  });

  it("keeps the full shell while the onboarding tour is active", () => {
    const tour = workspaceSurface(
      fromHealth(connectedHealth, { workspaceOpen: true, tourActive: true }),
    );
    expect(tour.phase).toBe("onboarding");
    expect(tour.minimalShell).toBe(false);
    expect(tour.firstRunLanding).toBe(true);
  });

  it("treats a reconnect after boot as the current surface, not boot", () => {
    const reconnecting = reduceHostHealth(connectedHealth, {
      type: "reconnect-start",
    });
    expect(reconnecting.booted).toBe(true);
    const surface = workspaceSurface(fromHealth(reconnecting));
    expect(surface.phase).toBe("chooser");
    expect(surface.bootPending).toBe(false);
    expect(surface.workspaceReady).toBe(false);
  });

  it("keeps the workspace phase but stops workspace work while unreachable", () => {
    const disconnected = reduceHostHealth(connectedHealth, {
      type: "transport-failed",
      detail: "Native host has exited.",
    });
    const surface = workspaceSurface(
      fromHealth(disconnected, { workspaceOpen: true, hasThread: true }),
    );
    expect(surface.phase).toBe("workspace");
    expect(surface.workspaceReady).toBe(false);
  });
});
