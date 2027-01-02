/// One explicit lifecycle for the OpenBrowser setup section: the boot
/// `openbrowser-ensure` run that installs the CLI and the harness MCP entries,
/// the three manual `openbrowser-install` actions (CLI, MCP, skills), and the
/// guarded `openbrowser-status` snapshots that both reconcile after a settle.
///
/// Each kind owns at most one install: a repeat click while that kind is in
/// flight is dropped, the other kinds keep their own spinner, notice, and
/// failure, only the newest request id for a kind clears its spinner or shows
/// its result, and a failure keeps the exact payload Try again replays. The
/// boot ensure line is separate, so its reply can never clear a failed kind,
/// and a manual install supersedes it so a late ensure reply paints neither a
/// notice nor an error. Replacing the boot effect cancels a running ensure
/// back to idle so the replacement can start a fresh one. A settled reply
/// merges the fields it owns into the shown status and then asks for one
/// fresh `openbrowser-status` snapshot, and only the newest snapshot request
/// may paint the whole status line.

import type {
  OpenBrowserEnsureResult,
  OpenBrowserInstallResult,
  OpenBrowserStatus,
} from "./catalog";

export type OpenBrowserInstallKind = "cli" | "mcp" | "skills";

export const OPEN_BROWSER_INSTALL_KINDS: readonly OpenBrowserInstallKind[] = [
  "cli",
  "mcp",
  "skills",
];

export type OpenBrowserInstallPayload = {
  kind: OpenBrowserInstallKind;
  /// The MCP target chosen when the click landed; Try again replays it even
  /// after the select moved on.
  target: string;
  /// The workspace folder the click used; Try again replays it.
  cwd: string | null;
};

export type OpenBrowserNotice = {
  tone: "ok" | "error";
  message: string;
};

export type OpenBrowserInstallFailure = {
  message: string;
  payload: OpenBrowserInstallPayload;
};

export type OpenBrowserInstallPending = {
  requestId: number;
  payload: OpenBrowserInstallPayload;
};

export type OpenBrowserEnsurePhase = "idle" | "running" | "done" | "error";

export type OpenBrowserEnsureState = {
  phase: OpenBrowserEnsurePhase;
  /// Request id of the boot ensure run; 0 until the boot check asks for one.
  requestId: number;
  /// The settled ensure line, else null.
  message: string | null;
};

export type OpenBrowserSetupState = {
  /// Monotonic id for the newest OpenBrowser ensure or install request.
  seq: number;
  ensure: OpenBrowserEnsureState;
  pending: Partial<Record<OpenBrowserInstallKind, OpenBrowserInstallPending>>;
  notices: Partial<Record<OpenBrowserInstallKind, OpenBrowserNotice>>;
  failures: Partial<Record<OpenBrowserInstallKind, OpenBrowserInstallFailure>>;
  /// Monotonic id for the newest `openbrowser-status` snapshot request.
  statusSeq: number;
  statusRequestId: number;
};

export const INITIAL_OPEN_BROWSER_SETUP: OpenBrowserSetupState = {
  seq: 0,
  ensure: { phase: "idle", requestId: 0, message: null },
  pending: {},
  notices: {},
  failures: {},
  statusSeq: 0,
  statusRequestId: 0,
};

function without<K extends string, V>(
  record: Partial<Record<K, V>>,
  key: K,
): Partial<Record<K, V>> {
  if (record[key] === undefined) return record;
  const next = { ...record };
  delete next[key];
  return next;
}

export type OpenBrowserEnsureBegin = {
  started: boolean;
  requestId: number | null;
  state: OpenBrowserSetupState;
};

/// Starts the boot `openbrowser-ensure` run. The boot check asks at most
/// once, so a second begin leaves the state unchanged.
export function beginOpenBrowserEnsure(
  state: OpenBrowserSetupState,
): OpenBrowserEnsureBegin {
  if (state.ensure.phase !== "idle" || state.ensure.requestId !== 0) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      ...state,
      seq: requestId,
      ensure: { phase: "running", requestId, message: null },
    },
  };
}

/// True only while `requestId` is still the boot ensure run on screen. A run
/// a manual install superseded is no longer current.
export function isOpenBrowserEnsureCurrent(
  state: OpenBrowserSetupState,
  requestId: number,
): boolean {
  return state.ensure.phase === "running" && state.ensure.requestId === requestId;
}

/// The boot effect is being replaced (a helper recovery bumps the boot
/// nonce). The old effect's pending ensure is abandoned back to idle so the
/// replacement boot check can start its own ensure; the old request id can
/// never settle or paint after this.
export function cancelOpenBrowserEnsure(
  state: OpenBrowserSetupState,
  requestId: number,
): OpenBrowserSetupState {
  if (!isOpenBrowserEnsureCurrent(state, requestId)) return state;
  return {
    ...state,
    ensure: { phase: "idle", requestId: 0, message: null },
  };
}

export type OpenBrowserStatusBegin = {
  requestId: number;
  state: OpenBrowserSetupState;
};

/// Starts one `openbrowser-status` snapshot request. Only the newest status
/// request may paint `openBrowser`; an older reply that lands after a newer
/// status request was sent is dropped.
export function beginOpenBrowserStatus(
  state: OpenBrowserSetupState,
): OpenBrowserStatusBegin {
  const statusSeq = state.statusSeq + 1;
  return {
    requestId: statusSeq,
    state: { ...state, statusSeq, statusRequestId: statusSeq },
  };
}

/// True only while `requestId` is still the newest status snapshot request.
export function isOpenBrowserStatusCurrent(
  state: OpenBrowserSetupState,
  requestId: number,
): boolean {
  return requestId !== 0 && state.statusRequestId === requestId;
}

/// The boot ensure settled. A reply that lands after a manual install began
/// was superseded, so it paints neither a notice nor an error.
export function openBrowserEnsureSettled(
  state: OpenBrowserSetupState,
  requestId: number,
  notice: OpenBrowserNotice,
): OpenBrowserSetupState {
  if (!isOpenBrowserEnsureCurrent(state, requestId)) return state;
  return {
    ...state,
    ensure: {
      phase: notice.tone === "ok" ? "done" : "error",
      requestId,
      message: notice.message,
    },
  };
}

/// Records that the boot `openbrowser-status` check failed before any ensure
/// run started, so the section shows a plain error instead of a loading line
/// that never settles.
export function openBrowserCheckFailed(
  state: OpenBrowserSetupState,
  message: string,
): OpenBrowserSetupState {
  if (state.ensure.requestId !== 0 || state.ensure.message !== null) return state;
  return { ...state, ensure: { phase: "error", requestId: 0, message } };
}

export type OpenBrowserInstallBegin = {
  started: boolean;
  requestId: number | null;
  state: OpenBrowserSetupState;
};

/// Starts one manual install for its kind. A repeat click while that kind is
/// in flight is dropped; each kind keeps its own spinner, notice, and
/// failure, so starting one never clears another. Starting a manual install
/// supersedes the boot ensure line, so a late ensure reply cannot paint over
/// the manual action.
export function beginOpenBrowserInstall(
  state: OpenBrowserSetupState,
  payload: OpenBrowserInstallPayload,
): OpenBrowserInstallBegin {
  if (state.pending[payload.kind]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      ...state,
      seq: requestId,
      ensure:
        state.ensure.phase === "idle" && state.ensure.message === null
          ? state.ensure
          : { phase: "idle", requestId: state.ensure.requestId, message: null },
      pending: {
        ...state.pending,
        [payload.kind]: { requestId, payload: { ...payload } },
      },
      notices: without(state.notices, payload.kind),
      failures: without(state.failures, payload.kind),
    },
  };
}

/// True only while `requestId` is still the newest request for its kind.
export function isOpenBrowserInstallCurrent(
  state: OpenBrowserSetupState,
  kind: OpenBrowserInstallKind,
  requestId: number,
): boolean {
  return state.pending[kind]?.requestId === requestId;
}

/// The newest reply for this kind succeeded: its spinner clears, its notice
/// shows, and its previous failure clears.
export function openBrowserInstallDone(
  state: OpenBrowserSetupState,
  kind: OpenBrowserInstallKind,
  requestId: number,
  notice: OpenBrowserNotice,
): OpenBrowserSetupState {
  if (!isOpenBrowserInstallCurrent(state, kind, requestId)) return state;
  return {
    ...state,
    pending: without(state.pending, kind),
    notices: { ...state.notices, [kind]: notice },
    failures: without(state.failures, kind),
  };
}

/// The newest reply for this kind failed: its spinner clears and the plain
/// error shows on that kind only with the exact payload Try again replays.
export function openBrowserInstallFailed(
  state: OpenBrowserSetupState,
  kind: OpenBrowserInstallKind,
  requestId: number,
  message: string,
): OpenBrowserSetupState {
  if (!isOpenBrowserInstallCurrent(state, kind, requestId)) return state;
  const pending = state.pending[kind];
  if (!pending) return state;
  return {
    ...state,
    pending: without(state.pending, kind),
    notices: without(state.notices, kind),
    failures: {
      ...state.failures,
      [kind]: { message, payload: pending.payload },
    },
  };
}

export type OpenBrowserRetry = {
  state: OpenBrowserSetupState;
  requestId: number;
  payload: OpenBrowserInstallPayload;
};

/// Replays one failed kind with the exact payload that failed. A kind that is
/// not failed, or that is already in flight again, returns null.
export function retryOpenBrowserInstall(
  state: OpenBrowserSetupState,
  kind: OpenBrowserInstallKind,
): OpenBrowserRetry | null {
  if (state.pending[kind]) return null;
  const failure = state.failures[kind];
  if (!failure) return null;
  const next = beginOpenBrowserInstall(state, failure.payload);
  if (!next.started || next.requestId === null) return null;
  return { state: next.state, requestId: next.requestId, payload: failure.payload };
}

export type OpenBrowserInstallView = {
  busy: boolean;
  notice: OpenBrowserNotice | null;
  failure: OpenBrowserInstallFailure | null;
};

export function openBrowserInstallView(
  state: OpenBrowserSetupState,
  kind: OpenBrowserInstallKind,
): OpenBrowserInstallView {
  return {
    busy: state.pending[kind] !== undefined,
    notice: state.notices[kind] ?? null,
    failure: state.failures[kind] ?? null,
  };
}

export type OpenBrowserEnsureView = {
  busy: boolean;
  message: string | null;
  failed: boolean;
};

export function openBrowserEnsureView(
  state: OpenBrowserSetupState,
): OpenBrowserEnsureView {
  return {
    busy: state.ensure.phase === "running",
    message: state.ensure.message,
    failed: state.ensure.phase === "error",
  };
}

export type OpenBrowserSetupView = {
  ensure: OpenBrowserEnsureView;
  install: Record<OpenBrowserInstallKind, OpenBrowserInstallView>;
};

export function openBrowserSetupView(
  state: OpenBrowserSetupState,
): OpenBrowserSetupView {
  return {
    ensure: openBrowserEnsureView(state),
    install: {
      cli: openBrowserInstallView(state, "cli"),
      mcp: openBrowserInstallView(state, "mcp"),
      skills: openBrowserInstallView(state, "skills"),
    },
  };
}

const OPEN_BROWSER_TARGET_LABELS: Record<string, string> = {
  claude: "Claude project",
  claude_global: "Claude global",
  codex: "Codex",
  opencode: "OpenCode",
};

/// The plain-English label for an MCP target id used by the OpenBrowser
/// install and ensure replies.
export function openBrowserTargetLabel(target: string): string {
  return OPEN_BROWSER_TARGET_LABELS[target] ?? target;
}

/// Folds the snapshot an install reply carries into the status already on
/// screen, touching only the fields that kind owns. The reply snapshot was
/// read after its own install finished, so it stays right when the follow-up
/// `openbrowser-status` refresh fails, and leaving the other kinds alone
/// keeps a slower kind from overwriting a newer kind's result.
export function mergeOpenBrowserInstallStatus(
  current: OpenBrowserStatus,
  reply: OpenBrowserStatus,
  payload: Pick<OpenBrowserInstallPayload, "kind" | "target">,
): OpenBrowserStatus {
  if (payload.kind === "cli") {
    return { ...current, cli: reply.cli, installers: reply.installers };
  }
  if (payload.kind === "skills") {
    return { ...current, skills_installed: reply.skills_installed };
  }
  const target = payload.target === "claude" ? "claude_project" : payload.target;
  const next = reply.mcp.find((entry) => entry.target === target);
  if (!next) return current;
  if (!current.mcp.some((entry) => entry.target === target)) {
    return { ...current, mcp: [...current.mcp, next] };
  }
  return {
    ...current,
    mcp: current.mcp.map((entry) => (entry.target === target ? next : entry)),
  };
}

/// Folds the snapshot an ensure reply carries into the status already on
/// screen, touching only what ensure owns: the CLI, its installers, and the
/// MCP entries it ran. Skills and the project MCP entry keep their values,
/// so a slow ensure cannot undo a manual kind's result. Callers merge only
/// while the ensure is still the newest action; a superseded ensure reply
/// still refreshes the status but paints nothing.
export function mergeOpenBrowserEnsureStatus(
  current: OpenBrowserStatus,
  reply: OpenBrowserStatus,
  targets: readonly string[],
): OpenBrowserStatus {
  let mcp = current.mcp;
  for (const target of targets) {
    const next = reply.mcp.find((entry) => entry.target === target);
    if (!next) continue;
    mcp = mcp.some((entry) => entry.target === target)
      ? mcp.map((entry) => (entry.target === target ? next : entry))
      : [...mcp, next];
  }
  return { ...current, cli: reply.cli, installers: reply.installers, mcp };
}

/// The plain-English notice for a settled `openbrowser-install` reply.
export function openBrowserInstallNotice(
  payload: Pick<OpenBrowserInstallPayload, "kind" | "target">,
  result: Pick<OpenBrowserInstallResult, "ok" | "already_configured" | "target">,
): OpenBrowserNotice {
  const target = openBrowserTargetLabel(result.target ?? payload.target);
  if (result.ok === false) {
    if (payload.kind === "cli") {
      return { tone: "error", message: "Could not install the OpenBrowser CLI." };
    }
    if (payload.kind === "mcp") {
      return { tone: "error", message: `Could not add OpenBrowser to ${target}.` };
    }
    return { tone: "error", message: "Could not install the OpenBrowser skills." };
  }
  if (payload.kind === "cli") {
    return { tone: "ok", message: "OpenBrowser CLI installed." };
  }
  if (payload.kind === "mcp") {
    return {
      tone: "ok",
      message: result.already_configured
        ? `OpenBrowser is already connected to ${target}.`
        : `OpenBrowser connected to ${target}.`,
    };
  }
  return { tone: "ok", message: "OpenBrowser skills installed." };
}

/// The plain-English notice for a settled `openbrowser-ensure` reply. A failed
/// MCP entry is named by its harness label, not its raw target id and error.
export function openBrowserEnsureNotice(
  result: Pick<OpenBrowserEnsureResult, "ok" | "cli" | "mcp">,
): OpenBrowserNotice {
  if (result.ok) {
    return { tone: "ok", message: "OpenBrowser CLI and MCP are ready." };
  }
  const cliFailed = !result.cli.ok;
  const targets = result.mcp
    .filter((entry) => !entry.ok)
    .map((entry) => openBrowserTargetLabel(entry.target));
  if (cliFailed && targets.length > 0) {
    return {
      tone: "error",
      message: `Could not install the OpenBrowser CLI or add it to ${targets.join(", ")}.`,
    };
  }
  if (cliFailed) {
    return { tone: "error", message: "Could not install the OpenBrowser CLI." };
  }
  if (targets.length > 0) {
    return {
      tone: "error",
      message: `Could not add OpenBrowser to ${targets.join(", ")}.`,
    };
  }
  return { tone: "error", message: "Could not finish setting up OpenBrowser." };
}
