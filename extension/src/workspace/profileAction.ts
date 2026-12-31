/// One explicit lifecycle for the Settings account profile switches
/// (`profile-use`). Each provider owns at most one in-flight switch: a repeat
/// click on a provider that is still switching is dropped, another provider
/// switches independently without clearing the first provider's spinner or
/// failure, only the newest request id for a provider clears its spinner or
/// shows its error, and a failure stays on its own provider row with Try again
/// until that provider switches again.

export type ProfileAction = "use";

export type ProfileActionRequest = {
  requestId: number;
  key: string;
  action: ProfileAction;
  /// The profile the user asked for, so Try again replays that profile even
  /// after the row's select changed or a catalog refresh moved the active
  /// value.
  profile: string;
};

export type ProfileActionFailure = {
  key: string;
  action: ProfileAction;
  profile: string;
  message: string;
};

export type ProfileActionState = {
  /// Monotonic id for the newest request across every provider.
  seq: number;
  /// In-flight switch per provider id.
  pending: Record<string, ProfileActionRequest>;
  /// Failure per provider id.
  failures: Record<string, ProfileActionFailure>;
};

export const INITIAL_PROFILE_ACTION: ProfileActionState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type ProfileActionBegin = {
  started: boolean;
  requestId: number | null;
  state: ProfileActionState;
};

/// Starts one provider's profile switch. A repeat click on the provider that
/// is already switching is dropped; another provider starts its own switch
/// without clearing the first provider's spinner or failure.
export function beginProfileAction(
  state: ProfileActionState,
  key: string,
  profile: string,
): ProfileActionBegin {
  if (state.pending[key]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [key]: { requestId, key, action: "use", profile },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its provider.
export function isProfileActionCurrent(
  state: ProfileActionState,
  key: string,
  requestId: number,
): boolean {
  return state.pending[key]?.requestId === requestId;
}

/// The newest reply for this provider landed, so its spinner clears.
export function profileActionDone(
  state: ProfileActionState,
  key: string,
  requestId: number,
): ProfileActionState {
  if (!isProfileActionCurrent(state, key, requestId)) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this provider landed, so its spinner clears, the
/// plain error shows on that provider only, and Try again remembers the
/// profile the user asked for.
export function profileActionFailed(
  state: ProfileActionState,
  key: string,
  requestId: number,
  message: string,
): ProfileActionState {
  if (!isProfileActionCurrent(state, key, requestId)) return state;
  const request = state.pending[key];
  if (!request) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: {
        key,
        action: request.action,
        profile: request.profile,
        message,
      },
    },
  };
}

export type ProfileActionRowView = {
  /// This provider has a profile switch in flight.
  busy: boolean;
  /// Plain failure for this provider only, else null.
  error: string | null;
  /// The profile Try again replays for this provider.
  retryProfile: string | null;
};

export function profileActionRow(
  state: ProfileActionState,
  key: string,
): ProfileActionRowView {
  const pending = state.pending[key];
  const failure = state.failures[key] ?? null;
  return {
    busy: pending !== undefined,
    error: failure?.message ?? null,
    retryProfile: failure?.profile ?? null,
  };
}
