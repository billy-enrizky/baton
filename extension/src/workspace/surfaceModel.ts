/// The top-level workspace surface is one explicit phase. Every render
/// decision and every deferred request reads this value, so a slow probe or a
/// missing helper can never paint a second surface or start workspace work
/// before the boot probe settles.
export type SurfacePhase =
  | "boot"
  | "helper"
  | "chooser"
  | "onboarding"
  | "workspace";

export type SurfaceBridge = "connecting" | "connected" | "unavailable";

export type SurfaceInput = {
  /// True once the first boot `status` probe has settled.
  booted: boolean;
  bridge: SurfaceBridge;
  /// True only for the missing-native-manifest error, never a command timeout.
  helperMissing: boolean;
  workspaceOpen: boolean;
  hasThread: boolean;
  hasMessages: boolean;
  workspaceSection: string;
  providerOnboardingDismissed: boolean;
  tourActive: boolean;
};

export type WorkspaceSurface = {
  phase: SurfacePhase;
  bootPending: boolean;
  helperVisible: boolean;
  chooseProjectView: boolean;
  firstRunLanding: boolean;
  minimalShell: boolean;
  transcriptVisible: boolean;
  workspaceReady: boolean;
};

/// Precedence is fixed: boot owns the first paint, a missing native manifest
/// owns the helper screen for every workspace state, then the chooser, then
/// onboarding, then the live workspace. `bridge === "connecting"` after boot
/// (a reconnect) keeps the surface that was already on screen.
export function workspaceSurface(input: SurfaceInput): WorkspaceSurface {
  const bootPending = !input.booted && input.bridge === "connecting";
  const helperVisible = input.bridge === "unavailable" && input.helperMissing;
  const chooser = !input.workspaceOpen && !input.hasThread && !input.hasMessages;
  const onboarding =
    input.workspaceOpen &&
    input.workspaceSection === "threads" &&
    !input.hasThread &&
    !input.hasMessages &&
    !input.providerOnboardingDismissed;

  const phase: SurfacePhase = bootPending
    ? "boot"
    : helperVisible
      ? "helper"
      : chooser
        ? "chooser"
        : onboarding
          ? "onboarding"
          : "workspace";

  return {
    phase,
    bootPending: phase === "boot",
    helperVisible: phase === "helper",
    chooseProjectView: phase === "chooser",
    firstRunLanding: phase === "onboarding",
    minimalShell:
      phase === "boot" ||
      phase === "helper" ||
      phase === "chooser" ||
      (phase === "onboarding" && !input.tourActive),
    transcriptVisible: phase === "workspace" && input.workspaceSection === "threads",
    workspaceReady: phase === "workspace" && input.bridge === "connected",
  };
}
