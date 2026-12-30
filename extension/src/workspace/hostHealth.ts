import type { Harness } from "./catalog";

export type TransportHealthEvent =
  | { ok: true }
  | { ok: false; detail: string };

export type BridgeState =
  | { kind: "connecting" }
  | { kind: "connected" }
  | { kind: "unavailable"; detail: string; helperMissing: boolean };

export type HostHealthState = {
  bridge: BridgeState;
  transportFailures: number;
  /// False until the first boot status probe settles. It distinguishes the
  /// initial connecting frame from a later Reconnect so the chooser does not
  /// flash before the helper manifest check answers.
  booted: boolean;
};

export type HostHealthAction =
  | { type: "boot-connected" }
  | { type: "boot-failed"; detail: string }
  | { type: "transport-ok" }
  | { type: "transport-failed"; detail: string }
  | { type: "reconnect-start" }
  | { type: "reconnect-failed"; detail: string }
  | { type: "helper-probe-succeeded" };

export const initialHostHealth: HostHealthState = {
  bridge: { kind: "connecting" },
  transportFailures: 0,
  booted: false,
};

const TRANSPORT_ERROR_PATTERNS = [
  "native host timed out",
  "native host ping timed out",
  "native host disconnected",
  "native host unavailable",
  "native host has exited",
  "native messaging host",
  "specified native messaging host not found",
  "bridge error",
  "could not establish connection",
  "receiving end does not exist",
  "extension context invalidated",
  "message port closed",
  "message channel closed",
];

/// Chrome suspends an MV3 service worker mid-request and rejects that message
/// with a closed message port or channel. The next message wakes a fresh
/// worker, so this is a worker restart, not a host disconnect, and it must
/// never flip the workspace to unreachable.
const WORKER_SUSPEND_PATTERNS = [
  "message channel closed before a response was received",
  "message port closed before a response was received",
  "a listener indicated an asynchronous response by returning true",
];

const DISCONNECT_ERROR_PATTERNS = [
  "native host disconnected",
  "native host unavailable",
  "native host has exited",
  "receiving end does not exist",
  "could not establish connection",
  "extension context invalidated",
  "bridge error",
];

/// Identifies transport-level bridge errors where the local Baton host or
/// native messaging pipe is unreachable, distinct from host-returned command
/// errors (such as `not_found`, `git_error`, or `not_permitted`).
export function isTransportError(detail: string): boolean {
  const lower = detail.trim().toLowerCase();
  if (!lower) return false;
  return TRANSPORT_ERROR_PATTERNS.some((pattern) => lower.includes(pattern));
}

/// Only a missing native messaging host manifest means the user still needs
/// to install the helper. A timeout or an unavailable ping while a host was
/// already reachable is a command failure, never a reason to leave the page.
export function isHelperMissingError(detail: string): boolean {
  const lower = detail.trim().toLowerCase();
  return (
    lower.includes("specified native messaging host not found") ||
    lower.includes("native messaging host not found")
  );
}

export function isWorkerSuspendError(detail: string): boolean {
  const lower = detail.trim().toLowerCase();
  return WORKER_SUSPEND_PATTERNS.some((pattern) => lower.includes(pattern));
}

/// A closed port or gone native host is an explicit disconnect. Timeouts need
/// two consecutive command failures before the status strip flips, so one slow
/// request cannot flicker the whole workspace.
export function isHostDisconnectError(detail: string): boolean {
  const lower = detail.trim().toLowerCase();
  return DISCONNECT_ERROR_PATTERNS.some((pattern) => lower.includes(pattern));
}

/// Ordinary command timeouts are recorded for diagnostics only. They never
/// flip a reachable host to unreachable: only an explicit native-port
/// disconnect, a missing manifest, or a failed readiness probe can change the
/// bridge. A slow `profiles` or `project-pick-folder` request must leave the
/// current page, its loading state, and its workspace intact.
export const TRANSPORT_FAILURE_LIMIT = 2;
export const BOOT_PROBE_ATTEMPTS = 12;

/// A missing manifest is terminal. A real timeout already exhausted the
/// service worker's cold-start budget, so retrying would only stretch the
/// wait; a quick disconnect while the service worker or native host wakes up
/// gets a short bounded retry.
export function shouldRetryBootProbe(detail: string, attempt: number): boolean {
  if (isHelperMissingError(detail)) return false;
  if (attempt + 1 >= BOOT_PROBE_ATTEMPTS) return false;
  const lower = detail.trim().toLowerCase();
  if (lower.includes("timed out") || lower.includes("native host unavailable")) {
    return false;
  }
  return true;
}

export function reduceHostHealth(
  state: HostHealthState,
  action: HostHealthAction,
): HostHealthState {
  switch (action.type) {
    case "reconnect-start":
      return {
        ...state,
        bridge: { kind: "connecting" },
        transportFailures: 0,
      };
    case "boot-connected":
      // A boot or reconnect probe that lands late must never walk the
      // workspace off a missing-manifest helper screen. Only the explicit
      // helper probe can clear it.
      if (state.bridge.kind === "unavailable" && state.bridge.helperMissing) {
        return state;
      }
      return { bridge: { kind: "connected" }, transportFailures: 0, booted: true };
    case "helper-probe-succeeded":
      return { bridge: { kind: "connected" }, transportFailures: 0, booted: true };
    case "boot-failed": {
      const helperMissing = isHelperMissingError(action.detail);
      return {
        bridge: { kind: "unavailable", detail: action.detail, helperMissing },
        transportFailures: 0,
        booted: true,
      };
    }
    case "reconnect-failed":
      return {
        bridge: { kind: "unavailable", detail: action.detail, helperMissing: false },
        transportFailures: 0,
        booted: state.booted,
      };
    case "transport-ok": {
      // A healthy request must not allocate a new state: every successful
      // poll would otherwise re-render the whole workspace.
      if (state.bridge.kind === "connected" && state.transportFailures === 0) {
        return state;
      }
      if (state.bridge.kind === "connecting") return state;
      if (state.bridge.kind === "unavailable" && state.bridge.helperMissing) {
        return state;
      }
      return {
        bridge: { kind: "connected" },
        transportFailures: 0,
        booted: state.booted,
      };
    }
    case "transport-failed": {
      if (state.bridge.kind !== "connected") {
        return state.transportFailures === 0
          ? state
          : { ...state, transportFailures: 0 };
      }
      if (isWorkerSuspendError(action.detail)) return state;
      if (isHelperMissingError(action.detail)) {
        return {
          bridge: {
            kind: "unavailable",
            detail: action.detail,
            helperMissing: true,
          },
          transportFailures: 0,
          booted: state.booted,
        };
      }
      if (isHostDisconnectError(action.detail)) {
        return {
          bridge: {
            kind: "unavailable",
            detail: action.detail,
            helperMissing: false,
          },
          transportFailures: 0,
          booted: state.booted,
        };
      }
      // A command timeout is not a disconnect. Keep the bridge connected
      // while recording that a request ran long; the command's own surface
      // shows a plain-language retry message.
      return {
        ...state,
        transportFailures: Math.min(
          state.transportFailures + 1,
          TRANSPORT_FAILURE_LIMIT,
        ),
      };
    }
  }
}

/// Status-bar sentence for an unreachable helper. Transport wording stays in
/// the collapsed Technical details; the visible copy says what happened.
export function transportDetailMessage(detail: string): string {
  return isTransportError(detail) ? "Baton Helper is not responding." : detail;
}

/// The page-level banner reports host command errors only. Transport failures
/// belong to the status strip, so a timeout that lands after a sibling
/// request's success cannot leave a stale banner on a connected workspace.
export function globalErrorBanner(detail: string | null): string | null {
  if (!detail) return null;
  return isTransportError(detail) ? null : detail;
}

/// Immediately picks a non-stale preview model when switching harnesses so the
/// composer never displays the previous harness's model while the new catalog
/// is loading.
export function harnessPreviewModel(
  harness: Pick<Harness, "model">,
  remembered?: { model?: string | null } | null,
): string {
  const saved = (remembered?.model ?? "").trim();
  if (saved) return saved;
  return (harness.model ?? "").trim();
}
