/// One explicit lifecycle for the Settings Remote access panel. The panel
/// reads `remote-status` when it opens, then runs at most one action at a
/// time: turn remote access on, turn it off, mint a new pairing code, or
/// revoke one paired phone. Every read and action carries a monotonic id so a
/// late reply never overwrites a newer status, clears a newer spinner, or
/// paints an error. A failed action keeps the last status and leaves its kind
/// and target so Try again replays exactly the same request.

export type RemoteDevice = {
  id: string;
  device: string;
  label: string;
  scopes: string[];
  state: string;
  issuedAt: string;
  expiresAt: string | null;
  lastSeenAt: string | null;
};

export type RemoteStatus = {
  enabled: boolean;
  bind: string;
  port: number | null;
  urls: string[];
  host: string;
  version: string;
  protocol: number;
  codeExpiresAt: string | null;
  code: string | null;
  pairingUrl: string | null;
  devices: RemoteDevice[];
};

export type RemoteLoadPhase = "idle" | "loading" | "ready" | "error";

export type RemoteActionKind = "enable" | "disable" | "pair" | "revoke";

export type RemoteAccessState = {
  /// Status read lifecycle. `ready` also covers a settled action.
  phase: RemoteLoadPhase;
  /// Monotonic id of the newest status read; older replies are dropped.
  loadSeq: number;
  /// True once any status read or action settled.
  loaded: boolean;
  /// Status read failure detail, only while `phase` is error.
  error: string | null;
  /// Last status snapshot. Kept across a failed refresh.
  status: RemoteStatus | null;
  /// The action in flight, else null. Only one action runs at a time.
  action: RemoteActionKind | null;
  /// The device a revoke action targets, else null.
  actionTarget: string | null;
  /// Monotonic id of the newest action; older replies are dropped.
  actionSeq: number;
  /// Failure detail of the newest action, else null.
  actionError: string | null;
  /// The action and target Try again replays after a failure.
  failedAction: RemoteActionKind | null;
  failedTarget: string | null;
};

export const INITIAL_REMOTE_ACCESS: RemoteAccessState = {
  phase: "idle",
  loadSeq: 0,
  loaded: false,
  error: null,
  status: null,
  action: null,
  actionTarget: null,
  actionSeq: 0,
  actionError: null,
  failedAction: null,
  failedTarget: null,
};

export type RemoteStatusRead = {
  requestId: number;
  state: RemoteAccessState;
};

/// Starts a status read. A read always supersedes the one in flight and keeps
/// the last status snapshot on screen.
export function beginRemoteLoad(state: RemoteAccessState): RemoteStatusRead {
  const requestId = state.loadSeq + 1;
  return {
    requestId,
    state: {
      ...state,
      phase: "loading",
      loadSeq: requestId,
      error: null,
    },
  };
}

/// True only while `requestId` is the newest read still in flight.
export function isRemoteLoadCurrent(
  state: RemoteAccessState,
  requestId: number,
): boolean {
  return state.phase === "loading" && state.loadSeq === requestId;
}

/// The newest status read landed.
export function remoteLoadOk(
  state: RemoteAccessState,
  requestId: number,
  status: RemoteStatus,
): RemoteAccessState {
  if (!isRemoteLoadCurrent(state, requestId)) return state;
  return {
    ...state,
    phase: "ready",
    loaded: true,
    error: null,
    status,
  };
}

/// The newest status read failed. The last snapshot stays.
export function remoteLoadFail(
  state: RemoteAccessState,
  requestId: number,
  detail: string,
): RemoteAccessState {
  if (!isRemoteLoadCurrent(state, requestId)) return state;
  return {
    ...state,
    phase: "error",
    loaded: true,
    error: detail,
  };
}

export type RemoteActionBegin = {
  started: boolean;
  requestId: number | null;
  state: RemoteAccessState;
};

/// Starts one Remote access action from idle. A click while any action runs is
/// dropped, and the action needs a loaded status to act on. Starting an action
/// invalidates a status read still in flight so its older snapshot cannot
/// land after the action's reply.
export function beginRemoteAction(
  state: RemoteAccessState,
  kind: RemoteActionKind,
  target?: string,
): RemoteActionBegin {
  if (state.action !== null || state.status === null) {
    return { started: false, requestId: null, state };
  }
  if (kind === "revoke" && (!target || target.length === 0)) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.actionSeq + 1;
  return {
    started: true,
    requestId,
    state: {
      ...state,
      phase: "ready",
      loadSeq: state.loadSeq + 1,
      error: null,
      action: kind,
      actionTarget: kind === "revoke" ? (target ?? null) : null,
      actionSeq: requestId,
      actionError: null,
      failedAction: null,
      failedTarget: null,
    },
  };
}

/// True while `requestId` is the action in flight.
export function isRemoteActionCurrent(
  state: RemoteAccessState,
  requestId: number,
): boolean {
  return state.action !== null && state.actionSeq === requestId;
}

export type RemoteActionResult =
  | { kind: "status"; status: RemoteStatus }
  | { kind: "revoked"; id: string; devices: RemoteDevice[] };

/// The newest action landed with its payload.
export function remoteActionDone(
  state: RemoteAccessState,
  requestId: number,
  result: RemoteActionResult,
): RemoteAccessState {
  if (!isRemoteActionCurrent(state, requestId)) return state;
  const settled: RemoteAccessState = {
    ...state,
    phase: "ready",
    loaded: true,
    error: null,
    action: null,
    actionTarget: null,
    actionError: null,
    failedAction: null,
    failedTarget: null,
  };
  if (result.kind === "status") {
    return { ...settled, status: result.status };
  }
  if (settled.status === null) return settled;
  return {
    ...settled,
    status: { ...settled.status, devices: result.devices },
  };
}

/// The newest action failed. Its kind and target stay for Try again.
export function remoteActionFailed(
  state: RemoteAccessState,
  requestId: number,
  detail: string,
): RemoteAccessState {
  if (!isRemoteActionCurrent(state, requestId)) return state;
  return {
    ...state,
    action: null,
    actionTarget: null,
    actionError: detail,
    failedAction: state.action,
    failedTarget: state.actionTarget,
  };
}

/// Leaving Settings invalidates any read or action still in flight.
export function resetRemoteAccess(state: RemoteAccessState): RemoteAccessState {
  if (
    state.phase === "idle" &&
    state.action === null &&
    state.status === null &&
    state.error === null &&
    state.actionError === null
  ) {
    return state;
  }
  return {
    ...INITIAL_REMOTE_ACCESS,
    loadSeq: state.loadSeq,
    actionSeq: state.actionSeq,
  };
}

export type RemoteAccessView = {
  loading: boolean;
  /// First load with no snapshot yet, so the panel shows one Loading line.
  loadingFirst: boolean;
  loadError: string | null;
  status: RemoteStatus | null;
  busy: boolean;
  running: RemoteActionKind | null;
  revoking: string | null;
  actionError: string | null;
  failedAction: RemoteActionKind | null;
  failedTarget: string | null;
};

export function remoteAccessView(state: RemoteAccessState): RemoteAccessView {
  return {
    loading: state.phase === "loading",
    loadingFirst: state.phase === "loading" && state.status === null,
    loadError: state.phase === "error" ? state.error : null,
    status: state.status,
    busy: state.action !== null,
    running: state.action,
    revoking: state.action === "revoke" ? state.actionTarget : null,
    actionError: state.actionError,
    failedAction: state.failedAction,
    failedTarget: state.failedTarget,
  };
}

/// True when the snapshot carries a pairing code that has not expired.
export function remoteCodeLive(status: RemoteStatus, nowMs: number): boolean {
  if (!status.code || !status.pairingUrl) return false;
  if (!status.codeExpiresAt) return true;
  const expires = Date.parse(status.codeExpiresAt);
  if (!Number.isFinite(expires)) return true;
  return expires > nowMs;
}

/// Minutes and seconds left on the pairing code, or null when expired or
/// absent. Used for the plain "Code expires in 4:59" line.
export function remoteCodeCountdown(
  status: RemoteStatus,
  nowMs: number,
): string | null {
  if (!status.codeExpiresAt) return null;
  const expires = Date.parse(status.codeExpiresAt);
  if (!Number.isFinite(expires)) return null;
  const remaining = Math.max(0, Math.floor((expires - nowMs) / 1000));
  if (remaining <= 0) return null;
  const minutes = Math.floor(remaining / 60);
  const seconds = remaining % 60;
  return `${minutes}:${secondText(seconds)}`;
}

function secondText(seconds: number): string {
  return seconds < 10 ? `0${seconds}` : String(seconds);
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function asString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function stringList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter((entry): entry is string => typeof entry === "string");
}

export function parseRemoteDevice(value: unknown): RemoteDevice | null {
  const record = asRecord(value);
  if (!record) return null;
  const id = asString(record.id);
  if (!id) return null;
  const label = asString(record.label) ?? "";
  const named = asString(record.device) ?? label.replace(/^mobile:\s*/, "").trim();
  const device = named.length > 0 ? named : id.slice(0, 8);
  return {
    id,
    device,
    label,
    scopes: stringList(record.scopes),
    state: asString(record.state) ?? "",
    issuedAt: asString(record.issued_at) ?? "",
    expiresAt: asString(record.expires_at),
    lastSeenAt: asString(record.last_seen_at),
  };
}

/// Reads a `remote-status`, `remote-enable`, `remote-disable`, or
/// `remote-pair-code` payload. Unknown fields are dropped, so the panel never
/// paints a malformed value.
export function parseRemoteStatus(value: unknown): RemoteStatus {
  const record = asRecord(value) ?? {};
  const devices = Array.isArray(record.devices)
    ? record.devices
        .map(parseRemoteDevice)
        .filter((entry): entry is RemoteDevice => entry !== null)
    : [];
  return {
    enabled: record.enabled === true,
    bind: asString(record.bind) ?? "",
    port: asNumber(record.port),
    urls: stringList(record.urls),
    host: asString(record.host) ?? "",
    version: asString(record.version) ?? "",
    protocol: asNumber(record.protocol) ?? 0,
    codeExpiresAt: asString(record.code_expires_at),
    code: asString(record.code),
    pairingUrl: asString(record.pairing_url),
    devices,
  };
}

/// Reads the `remote-revoke` reply into the list of remaining devices.
export function parseRemoteRevoke(value: unknown): RemoteActionResult | null {
  const record = asRecord(value);
  if (!record || record.revoked !== true) return null;
  const id = asString(record.id) ?? "";
  const devices = Array.isArray(record.devices)
    ? record.devices
        .map(parseRemoteDevice)
        .filter((entry): entry is RemoteDevice => entry !== null)
    : [];
  return { kind: "revoked", id, devices };
}

/// Plain-English message for a failed Remote access action. Transport
/// failures keep the shared "Baton Helper is not responding." line; everything
/// else is the host message without the raw command name.
export function remoteActionErrorMessage(detail: string): string {
  return detail.trim().length > 0 ? detail : "Something went wrong.";
}
