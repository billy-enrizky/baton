/// One explicit lifecycle for the Changes and Checks git workflow actions
/// (`git-commit`, `git-push`, `git-pr-create`, `git-pr-review`, `git-pr-merge`)
/// and their confirmation forms. Each action owns at most one open form and
/// one in-flight request: a repeat confirm on an action that is already
/// working is dropped, another action opens its form and runs independently
/// without clearing the first action's spinner, form, failure, or notice, only
/// the newest request id for an action clears its spinner or shows its result,
/// a failure keeps that action's form open and remembers the exact payload Try
/// again should replay, and Cancel is ignored while that action is working.

import type {
  GitPrCreateResult,
  GitPrMergeMethod,
  GitPrReviewAction,
} from "./catalog";

export type GitActionKind =
  | "commit"
  | "push"
  | "pr-create"
  | "pr-review"
  | "pr-merge";

export type GitActionPayload =
  | { kind: "commit"; message: string; mode: "all" | "staged" }
  | { kind: "push"; remote: string }
  | { kind: "pr-create"; title: string }
  | { kind: "pr-review"; action: GitPrReviewAction; body: string }
  | { kind: "pr-merge"; method: GitPrMergeMethod };

export type GitActionNotice =
  | { kind: "text"; message: string }
  | { kind: "pr"; result: GitPrCreateResult };

export type GitActionRequest = {
  requestId: number;
  payload: GitActionPayload;
};

export type GitActionFailure = {
  payload: GitActionPayload;
  message: string;
};

export type GitActionState = {
  /// Monotonic id for the newest request across every action.
  seq: number;
  /// Whether each action's confirmation form is open.
  forms: Record<GitActionKind, boolean>;
  /// In-flight request per action.
  pending: Partial<Record<GitActionKind, GitActionRequest>>;
  /// Result notice per action.
  notices: Partial<Record<GitActionKind, GitActionNotice>>;
  /// Failure per action; Try again replays its payload.
  failures: Partial<Record<GitActionKind, GitActionFailure>>;
};

export const INITIAL_GIT_ACTION: GitActionState = {
  seq: 0,
  forms: {
    commit: false,
    push: false,
    "pr-create": false,
    "pr-review": false,
    "pr-merge": false,
  },
  pending: {},
  notices: {},
  failures: {},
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

/// Opens one action's confirmation form and clears that action's previous
/// notice and failure. An open form or a working action is left alone.
export function openGitAction(
  state: GitActionState,
  kind: GitActionKind,
): GitActionState {
  if (state.pending[kind] || state.forms[kind]) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: true },
    notices: without(state.notices, kind),
    failures: without(state.failures, kind),
  };
}

/// Closes one action's confirmation form and clears its notice and failure.
/// Cancel is ignored while that action's request is in flight.
export function closeGitAction(
  state: GitActionState,
  kind: GitActionKind,
): GitActionState {
  if (state.pending[kind]) return state;
  if (
    !state.forms[kind] &&
    state.notices[kind] === undefined &&
    state.failures[kind] === undefined
  ) {
    return state;
  }
  return {
    ...state,
    forms: { ...state.forms, [kind]: false },
    notices: without(state.notices, kind),
    failures: without(state.failures, kind),
  };
}

/// Closes one action's form and clears its notice and failure when the user
/// edits its inputs. Editing is ignored while that action is working so its
/// form and spinner stay on screen.
export function editGitAction(
  state: GitActionState,
  kind: GitActionKind,
): GitActionState {
  if (state.pending[kind]) return state;
  const notices = without(state.notices, kind);
  const failures = without(state.failures, kind);
  if (
    !state.forms[kind] &&
    notices === state.notices &&
    failures === state.failures
  ) {
    return state;
  }
  return {
    ...state,
    forms: { ...state.forms, [kind]: false },
    notices,
    failures,
  };
}

export type GitActionBegin = {
  started: boolean;
  requestId: number | null;
  state: GitActionState;
};

/// Starts one action with its exact payload. A repeat confirm on an action
/// that is already working is dropped; another action starts its own request
/// without clearing the first action's spinner, form, failure, or notice.
export function beginGitAction(
  state: GitActionState,
  payload: GitActionPayload,
): GitActionBegin {
  const kind = payload.kind;
  if (state.pending[kind]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  return {
    started: true,
    requestId,
    state: {
      ...state,
      seq: requestId,
      pending: { ...state.pending, [kind]: { requestId, payload } },
      notices: without(state.notices, kind),
      failures: without(state.failures, kind),
    },
  };
}

/// True only while `requestId` is still the newest request for its action.
export function isGitActionCurrent(
  state: GitActionState,
  kind: GitActionKind,
  requestId: number,
): boolean {
  return state.pending[kind]?.requestId === requestId;
}

/// The newest success reply for an action settled it: its spinner clears, its
/// confirmation form closes, and its notice shows.
export function gitActionDone(
  state: GitActionState,
  kind: GitActionKind,
  requestId: number,
  notice: GitActionNotice,
): GitActionState {
  if (!isGitActionCurrent(state, kind, requestId)) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: false },
    pending: without(state.pending, kind),
    notices: { ...state.notices, [kind]: notice },
    failures: without(state.failures, kind),
  };
}

/// The newest failure for an action settled it: its spinner clears, its
/// confirmation form stays open, and the plain error and exact payload for Try
/// again are kept for that action only.
export function gitActionFailed(
  state: GitActionState,
  kind: GitActionKind,
  requestId: number,
  message: string,
): GitActionState {
  const request = state.pending[kind];
  if (!request || request.requestId !== requestId) return state;
  return {
    ...state,
    forms: { ...state.forms, [kind]: true },
    pending: without(state.pending, kind),
    notices: without(state.notices, kind),
    failures: {
      ...state.failures,
      [kind]: { payload: request.payload, message },
    },
  };
}

/// Drops transport failures from every action once a later host request
/// succeeds, so a stale transport timeout cannot linger after the host is
/// reachable again. Non-transport errors stay.
export function clearGitActionTransportErrors(
  state: GitActionState,
  isTransport: (message: string) => boolean,
): GitActionState {
  const failures = { ...state.failures };
  let changed = false;
  for (const kind of Object.keys(failures) as GitActionKind[]) {
    const failure = failures[kind];
    if (failure && isTransport(failure.message)) {
      delete failures[kind];
      changed = true;
    }
  }
  return changed ? { ...state, failures } : state;
}

export type GitActionView = {
  formOpen: boolean;
  busy: boolean;
  notice: GitActionNotice | null;
  failure: GitActionFailure | null;
};

export function gitActionView(
  state: GitActionState,
  kind: GitActionKind,
): GitActionView {
  return {
    formOpen: state.forms[kind],
    busy: state.pending[kind] !== undefined,
    notice: state.notices[kind] ?? null,
    failure: state.failures[kind] ?? null,
  };
}

/// The exact payload of the failed action so Try again replays what the user
/// asked for rather than whatever the form shows now.
export function gitActionRetryPayload(
  state: GitActionState,
  kind: GitActionKind,
): GitActionPayload | null {
  return state.failures[kind]?.payload ?? null;
}

/// The text of a settled notice for the four actions that show a sentence.
export function gitActionNoticeText(view: GitActionView): string | null {
  return view.notice?.kind === "text" ? view.notice.message : null;
}
