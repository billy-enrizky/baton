/// One explicit lifecycle for the Skills & MCP skill publish action
/// (`skill-publish`) and its per-skill confirmation form. Each skill key owns
/// at most one open form and one in-flight publish: a repeat click on a skill
/// that is already publishing is dropped, another skill opens its own form and
/// publishes independently without clearing the first skill's spinner, form,
/// failure, or notice, only the newest request id for a skill clears its
/// spinner or shows its result, and a failure keeps the form and remembers the
/// exact payload Try again should replay.

export type SkillPublishPayload = {
  skill: string;
  source: string;
  path: string;
  target: string;
  replace: boolean;
  cwd?: string;
};

export type SkillPublishForm = {
  target: string;
  replace: boolean;
};

export type SkillPublishPending = {
  requestId: number;
  key: string;
  payload: SkillPublishPayload;
};

export type SkillPublishFailure = {
  key: string;
  payload: SkillPublishPayload;
  message: string;
};

export type SkillPublishState = {
  /// Monotonic id for the newest publish across every skill.
  seq: number;
  /// Open confirmation form per skill key.
  forms: Record<string, SkillPublishForm>;
  /// In-flight publish per skill key.
  pending: Record<string, SkillPublishPending>;
  /// Failure per skill key.
  failures: Record<string, SkillPublishFailure>;
  /// Success notice per skill key.
  notices: Record<string, string>;
};

export const INITIAL_SKILL_PUBLISH: SkillPublishState = {
  seq: 0,
  forms: {},
  pending: {},
  failures: {},
  notices: {},
};

export function skillPublishKey(source: string, name: string): string {
  return `${source}:${name}`;
}

/// Opens one skill's confirmation form with the default target and clears that
/// skill's previous failure and notice. An open form or a publishing skill is
/// left alone.
export function openSkillPublish(
  state: SkillPublishState,
  key: string,
  target: string,
): SkillPublishState {
  if (state.pending[key] || state.forms[key]) return state;
  const failures = { ...state.failures };
  delete failures[key];
  const notices = { ...state.notices };
  delete notices[key];
  return {
    ...state,
    forms: { ...state.forms, [key]: { target, replace: false } },
    failures,
    notices,
  };
}

export function setSkillPublishTarget(
  state: SkillPublishState,
  key: string,
  target: string,
): SkillPublishState {
  const form = state.forms[key];
  if (!form || state.pending[key] || form.target === target) return state;
  return {
    ...state,
    forms: { ...state.forms, [key]: { ...form, target } },
  };
}

export function setSkillPublishReplace(
  state: SkillPublishState,
  key: string,
  replace: boolean,
): SkillPublishState {
  const form = state.forms[key];
  if (!form || state.pending[key] || form.replace === replace) return state;
  return {
    ...state,
    forms: { ...state.forms, [key]: { ...form, replace } },
  };
}

/// Closes one skill's form and clears its inline failure or success notice.
/// Cancel is ignored while that skill's publish is in flight.
export function closeSkillPublish(
  state: SkillPublishState,
  key: string,
): SkillPublishState {
  if (state.pending[key]) return state;
  const hasForm = state.forms[key] !== undefined;
  const hasFailure = state.failures[key] !== undefined;
  const hasNotice = state.notices[key] !== undefined;
  if (!hasForm && !hasFailure && !hasNotice) return state;
  const forms = { ...state.forms };
  delete forms[key];
  const failures = { ...state.failures };
  delete failures[key];
  const notices = { ...state.notices };
  delete notices[key];
  return { ...state, forms, failures, notices };
}

export type SkillPublishBegin = {
  started: boolean;
  requestId: number | null;
  state: SkillPublishState;
};

/// Starts one skill's publish. A repeat click on a skill that is already
/// publishing is dropped; another skill starts its own request without
/// clearing the first skill's spinner, failure, or notice.
export function beginSkillPublish(
  state: SkillPublishState,
  key: string,
  payload: SkillPublishPayload,
): SkillPublishBegin {
  if (state.pending[key] || !payload.target.trim()) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  const notices = { ...state.notices };
  delete notices[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      forms: {
        ...state.forms,
        [key]: { target: payload.target, replace: payload.replace },
      },
      pending: {
        ...state.pending,
        [key]: { requestId, key, payload },
      },
      failures,
      notices,
    },
  };
}

/// True only while `requestId` is still the newest request for its skill.
export function isSkillPublishCurrent(
  state: SkillPublishState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest reply for this skill landed, so its spinner and form clear and
/// its success notice shows below the row.
export function skillPublishDone(
  state: SkillPublishState,
  key: string,
  requestId: number,
  notice: string,
): SkillPublishState {
  if (!isSkillPublishCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const forms = { ...state.forms };
  delete forms[key];
  const failures = { ...state.failures };
  delete failures[key];
  return {
    ...state,
    forms,
    pending,
    failures,
    notices: { ...state.notices, [key]: notice },
  };
}

/// The newest failure for this skill landed, so its spinner clears, the plain
/// error shows on that skill only, the form stays open, and Try again replays
/// the exact payload the user sent.
export function skillPublishFailed(
  state: SkillPublishState,
  key: string,
  requestId: number,
  message: string,
): SkillPublishState {
  if (!isSkillPublishCurrent(state, key, requestId)) return state;
  const request = state.pending[key];
  if (!request) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const notices = { ...state.notices };
  delete notices[key];
  return {
    ...state,
    pending,
    failures: {
      ...state.failures,
      [key]: { key, payload: request.payload, message },
    },
    notices,
  };
}

export type SkillPublishRowView = {
  /// This skill's confirmation form, else null.
  form: SkillPublishForm | null;
  /// This skill has a publish request in flight.
  busy: boolean;
  /// Plain failure for this skill only, else null.
  error: string | null;
  /// The exact publish payload Try again replays for this skill.
  retryRequest: SkillPublishPayload | null;
  /// Success message for this skill only, else null.
  notice: string | null;
};

export function skillPublishRow(
  state: SkillPublishState,
  key: string,
): SkillPublishRowView {
  const failure = state.failures[key] ?? null;
  return {
    form: state.forms[key] ?? null,
    busy: state.pending[key] !== undefined,
    error: failure?.message ?? null,
    retryRequest: failure?.payload ?? null,
    notice: state.notices[key] ?? null,
  };
}
